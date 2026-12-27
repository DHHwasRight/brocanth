#!/usr/bin/env bash
# `mise run generated [-- <unit>...]`: builds and tests the generated
# projects. That is each crate test that calls
# `brocanth_scaffold::testing::build`, and each golden shape of the CLI.
#
# The work is cut into units, one generated project build or a few each,
# so the scheduler can spread them:
#
#   <crate>:<file>:<test>   one test of a crate's test file, run alone
#                           (`cargo test -p <crate> --test <file> -- --exact
#                           <test>`). A test file builds its projects one at
#                           a time under a process-wide lock, so one
#                           process per test lets them run side by side.
#   shape:<name>            one golden shape of the CLI.
#
# A test file is found by its text: it names `testing::build` (or
# `build_turn`, `build_target`, `building`). So the end-to-end scenarios of
# the CLI binary, `crates/brocanth-cli/tests/e2e.rs`, are units too:
# `brocanth-cli` picks them.
#
# The arguments filter the units. An argument picks each unit that it
# names or that starts with it and a colon: `brocanth-auth` picks every
# test of that crate, `brocanth-storage:scaffold_index` one file, `shape`
# every golden shape, `shape:model` one shape. No argument picks every
# unit. `mise run golden` is `mise run generated -- shape`.
#
# Every unit runs. A failure is collected, not fatal, so one broken crate
# does not hide the next. The task fails at the end if any unit failed.
#
# The builds share one warm target directory, the seed: `target/generated`.
# Each project builds the versions of this workspace's Cargo.lock, with
# `--locked` (`brocanth_scaffold::testing::pin`), so a new crates.io release
# changes nothing here until `cargo update` changes that file.
#
# The generated builds carry no debug info: `BROCANTH_BUILD_DEBUG`
# (default: 0) becomes their `CARGO_PROFILE_DEV_DEBUG` and
# `CARGO_PROFILE_TEST_DEBUG`, and this workspace's own test binaries keep
# theirs. Built with `line-tables-only`, the same crates took a third more
# disk, and on macOS one object file per codegen unit stayed beside each
# library (21 000 of the seed's 36 000 files). A failing test still names
# the `file:line` of its panic. A seed built with other debug info is
# deleted at the start: none of its artifacts would serve again.
#
# A project that passes leaves no artifact of its own behind:
# `brocanth_scaffold::testing::clean` runs `cargo clean --package` on it.
# Its sources are new at each build, so it rebuilds anyway; kept, the old
# builds took 6.8 GB of a 33 GB seed (all named `my-blog`).
#
# On macOS the units run on workers. Cargo locks a target directory, and
# two builds in one take turns, so each worker has its own. One shared
# target is not safe here either: cargo leaves the path of a root package
# out of its hash, so two projects of one name get one test binary, and
# cargo runs the binary of the first for the second when the second's
# files are older than it. The test's own lock orders the builds of one
# process only. Worker 1 builds
# in the seed itself. Each other worker builds in a copy-on-write clone of
# the seed (APFS `clonefile`), taken before the workers start: a clone takes
# seconds and no disk until a build rewrites a file. A seed that has never
# built anything is primed first: worker 1 runs the first unit alone, with
# every build job, so the clones start from a built framework and do not
# each build it again.
#
# The worker count is `BROCANTH_GENERATED_JOBS`, or else half the cores, as
# many as the free disk allows: each worker other than the first takes up
# to `BROCANTH_GENERATED_WORKER_GB` (default: 6) for what it rebuilds, over
# a floor of `BROCANTH_GENERATED_MIN_FREE_GB` (default: 25) left free. A
# clone grows only by what its builds rewrite. Measured on 2026-12-27: 0.03
# to 0.4 GB per clone when the framework and its dependencies have not
# changed since the seed; 1.9 GB for a clone that built three shapes after
# a new `syn` release rebuilt every crate above it; about 8 GB per worker
# for a whole run after a change to `brocanth` (60 GB free fell to 25 GB
# with 4 workers, with debug info). The default covers that last case. A
# worker other than the first stops taking units, and deletes its clone,
# when the free disk falls under that floor; worker 1 does the rest. The
# build jobs are shared out: each worker gets twice CARGO_BUILD_JOBS
# (default: the core count) divided by the worker count. Twice: a build in
# a warm target compiles a few crates one after another and rarely uses
# all its jobs, and a long unit that runs alone at the end (`everything`)
# gets more than one core.
#
# The slowest units start first, by the times of the last run
# (`target/generated-times`), so a long unit does not start last while the
# other workers sit idle. A unit with no time goes first.
#
# The seed stays warm: what did not change stays built, and worker 1 keeps
# what it rebuilt. The clones are deleted at the end, with what they
# rebuilt. Merging them back into the seed is not safe: two target
# directories mixed file by file gave cargo a fingerprint without its
# `.rmeta`. `BROCANTH_SHAPES_KEEP=1` keeps the clones to debug.
#
# Elsewhere (Linux, CI) a clone is a full copy, so the units run one after
# another in the seed itself.
set -u
root=$PWD
seed="$root/target/generated"
golden=the_golden_shapes_build_and_pass_their_own_tests
export BROCANTH_BUILD=1
# The generated builds carry no debug info (see the head of this file).
export BROCANTH_BUILD_DEBUG=${BROCANTH_BUILD_DEBUG:-0}
# A seed built with other debug info holds no artifact these builds can
# use, only disk: it starts over.
stamp="$seed/.brocanth-build-debug"
if [ -d "$seed/debug" ] && [ "$(cat "$stamp" 2>/dev/null)" != "$BROCANTH_BUILD_DEBUG" ]; then
  echo "generated: the seed was built with other debug info; deleting it"
  rm -rf "$seed"
fi
mkdir -p "$seed"
echo "$BROCANTH_BUILD_DEBUG" > "$stamp"
started=$(date +%s)

# Whether an argument picks the unit: it names it, or a group above it.
picks() {
  local w
  [ -z "$wanted" ] && return 0
  for w in $wanted; do
    case $1 in "$w" | "$w":*) return 0 ;; esac
  done
  return 1
}
wanted="$*"

cores=$(sysctl -n hw.ncpu 2>/dev/null || nproc)

# The test binaries first, with every core. One package at a time: built
# together, cargo unifies their features and builds other variants. Each
# binary lists its tests, and each test is a unit. A binary that does not
# build lists nothing; it stays one unit, which fails and shows the error.
echo "generated: building the test binaries"
units=""
for file in $(grep -l 'testing::build' crates/*/tests/*.rs); do
  krate=$(echo "$file" | cut -d/ -f2)
  bin="$krate:$(basename "$file" .rs)"
  # Built only when an argument picks it or one of its tests.
  if [ -n "$wanted" ]; then
    hit=""
    for w in $wanted; do
      case $bin: in "$w":*) hit=1 ;; esac
      case $w in "$bin":*) hit=1 ;; esac
    done
    [ -n "$hit" ] || continue
  fi
  names=$(cargo test -q -p "$krate" --test "${bin#*:}" -- --list 2>/dev/null | sed -n 's/: test$//p')
  if [ -z "$names" ]; then
    picks "$bin" && units="$units $bin"
    continue
  fi
  for name in $names; do
    picks "$bin:$name" && units="$units $bin:$name"
  done
done
shaped=""
[ -z "$wanted" ] && shaped=1
for w in $wanted; do case $w in shape | shape:*) shaped=1 ;; esac; done
if [ -n "$shaped" ]; then
  shapes=$(env BROCANTH_SHAPES_LIST=1 cargo test -q -p brocanth-cli --bin brocanth \
    -- --ignored --nocapture "$golden" 2>/dev/null | sed -n 's/^shape /shape:/p')
  # No list: the CLI test does not build. It runs whole, to show the error.
  [ -n "$shapes" ] || shapes="shapes"
  # Before the crates' tests: with no times yet, the largest shape goes
  # first, and primes an empty seed with the most of the framework.
  first=""
  for item in $shapes; do
    { [ "$item" = shapes ] || picks "$item"; } && first="$first $item"
  done
  units="$first$units"
fi
# An argument that picks nothing is a typing error, not an empty run.
for w in $wanted; do
  hit=""
  for item in $units; do case $item in "$w" | "$w":* | shapes) hit=1 ;; esac; done
  if [ -z "$hit" ]; then
    echo "error: generated: \`$w\` names no unit" >&2
    echo "help: name a crate (brocanth-auth), a test file (brocanth-auth:scaffold), a test (brocanth-auth:scaffold:<test>), \`shape\` or a shape (shape:model)" >&2
    exit 2
  fi
done
count=$(echo "$units" | wc -w | tr -d ' ')
if [ "$count" -eq 0 ]; then
  echo "generated: no unit to run"
  exit 0
fi

# The slowest units first, by the times of the last run.
times="$root/target/generated-times"
order=$(for item in $units; do
  t=$(awk -v i="$item" '$2 == i { print $1 }' "$times" 2>/dev/null)
  echo "${t:-100000} $item"
done | sort -rn -s -k1,1 | cut -d' ' -f2)

# The workers: half the cores, no more than the free disk allows, no more
# than the units.
free_gb() { df -k "$root" | awk 'NR == 2 { print int($4 / 1048576) }'; }
floor=${BROCANTH_GENERATED_MIN_FREE_GB:-25}
per=${BROCANTH_GENERATED_WORKER_GB:-6}
if [ "$(uname)" != Darwin ]; then
  workers=1
elif [ -n "${BROCANTH_GENERATED_JOBS:-}" ]; then
  workers=$BROCANTH_GENERATED_JOBS
else
  workers=$(( cores / 2 ))
  room=$(( ($(free_gb) - floor) / per + 1 ))
  [ "$room" -lt "$workers" ] && workers=$room
fi
[ "$workers" -gt "$count" ] && workers=$count
[ "$workers" -ge 1 ] || workers=1
jobs=$(( 2 * ${CARGO_BUILD_JOBS:-$cores} / workers ))
[ "$jobs" -ge 1 ] || jobs=1

run="$root/target/generated-run"
rm -rf "$run"
mkdir -p "$run/claims" "$run/logs" "$run/failed"
# Each shape test's projects (BROCANTH_SHAPES_DIR) live outside the
# repository: under it, cargo finds the workspace's Cargo.toml above a
# generated project and refuses to build it. One directory per run, made
# here and removed with the run directory at the end, also after a failure
# or a Ctrl-C, so a stopped test leaves nothing behind.
shapes_root=$(mktemp -d "${TMPDIR:-/tmp}/brocanth-shapes-run.XXXXXX")
if [ -z "${BROCANTH_SHAPES_KEEP:-}" ]; then
  trap 'rm -rf "$run" "$shapes_root"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
fi

# Runs one unit in a target directory, with a number of build jobs.
unit() {
  local item=$1 target=$2 jobs=$3 start rc secs
  start=$(date +%s)
  case $item in
    shapes)
      env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" BROCANTH_SHAPES_JOBS=1 \
        BROCANTH_SHAPES_DIR="$shapes_root/all" \
        cargo test -p brocanth-cli --bin brocanth -- --ignored "$golden" ;;
    shape:*)
      env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" \
        BROCANTH_SHAPES="${item#shape:}" BROCANTH_SHAPES_JOBS=1 \
        BROCANTH_SHAPES_DIR="$shapes_root/${item#shape:}" \
        cargo test -p brocanth-cli --bin brocanth -- --ignored "$golden" ;;
    *:*:*)
      local krate=${item%%:*} rest=${item#*:}
      env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" \
        cargo test -p "$krate" --test "${rest%%:*}" -- --exact "${rest#*:}" ;;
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
}

# A seed that never built anything: the units run alone in it, with every
# build job, until one builds a project there. The clones then copy a built
# framework.
if [ "$workers" -gt 1 ]; then
  for item in $order; do
    [ -d "$seed/debug" ] && break
    echo "generated: priming the empty seed with $item"
    mkdir "$run/claims/$item"
    unit "$item" "$seed" "${CARGO_BUILD_JOBS:-$cores}"
  done
fi

# `seq 2 1` counts down on macOS.
for w in $(seq 1 "$workers"); do [ "$w" -gt 1 ] && cp -c -R "$seed" "$run/$w" & done
wait
echo "generated: $count units on $workers workers, $jobs build jobs each, $(free_gb) GB free"

# Each worker takes the next unit no other worker took: `mkdir` claims it,
# and fails when the claim exists.
worker() {
  local w=$1 item target="$run/$1"
  [ "$w" -eq 1 ] && target=$seed
  for item in $order; do
    if [ "$w" -gt 1 ] && [ "$(free_gb)" -lt "$floor" ]; then
      echo "generated: worker $w stops: under $floor GB free"
      rm -rf "$target"
      return
    fi
    mkdir "$run/claims/$item" 2>/dev/null || continue
    unit "$item" "$target" "$jobs"
  done
}
for w in $(seq 1 "$workers"); do worker "$w" & done
wait

# `mise run clean-stale` deletes the seed's units that no build read since
# its mark. A unit that only a clone read is read in the clone, not in the
# seed: copy those reads back, so the unit stays warm in the seed.
if [ -f "$seed/debug/.clean-stale-mark" ]; then
  for w in $(seq 2 "$workers"); do
    [ -d "$run/$w/debug/.fingerprint" ] || continue
    (cd "$run/$w/debug/.fingerprint" && find . -mindepth 2 -type f -newerat 2000-01-02) \
      | sed -E 's#^\./([^/]+)/.*$#\1#' | sort -u \
      | while IFS= read -r unit; do
          [ -d "$seed/debug/.fingerprint/$unit" ] && touch -a "$seed/debug/.fingerprint/$unit"/*
        done
  done
fi

# This run's times, and the older ones of the units it did not run.
touch "$times"
awk 'NR == FNR { seen[$2] = 1; print; next } !($2 in seen)' "$run/times" "$times" > "$times.new"
mv "$times.new" "$times"
echo "generated: $count units in $(( $(date +%s) - started ))s, $(free_gb) GB free"

# Prints each failed unit and its output, then fails.
failed=$(ls "$run/failed")
[ -z "$failed" ] && exit 0
for item in $failed; do
  printf '\n===== %s =====\n' "$item" >&2
  cat "$run/logs/$item.log" >&2
done
echo "generated: these units failed:" >&2
for item in $failed; do echo "  $item" >&2; done
exit 1
