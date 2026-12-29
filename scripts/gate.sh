#!/usr/bin/env bash
# `mise run gate [-- options]`: the merge gate of one change. It checks the
# crates that the change touches, and nothing else.
#
#   scripts/gate.sh                  the change since the merge-base with main
#   scripts/gate.sh --base <ref>     the change since the merge-base with <ref>
#   scripts/gate.sh <crate>...       these crates (and what the set adds)
#   scripts/gate.sh --list           print the set and the reasons, run nothing
#   scripts/gate.sh --skip a,b       skip these steps
#   scripts/gate.sh --only a,b       run only these steps
#   scripts/gate.sh --fail-fast      stop at the first step that fails
#
# The change is `git diff --name-only <base>...HEAD`, and the changes in the
# working tree that are not committed yet. The set of crates:
#
# 1. Each workspace package that holds a changed file.
# 2. Each package that depends on one of them in the workspace (normal,
#    build or dev dependency), again and again. The walk does not go
#    through brocanth-cli: every module crate takes the CLI as a
#    dev-dependency for its goldens, and the CLI takes every module crate,
#    so a walk through it gives every crate.
# 3. The golden neighbours: each crate with a golden file that holds the
#    project of a changed crate (a `<crate> = ` line of a generated
#    Cargo.toml). A change of brocanth-admin's module changes the goldens of
#    each module crate that picks `admin`.
# 4. brocanth-cli is never in the set: its tests, the CLI goldens, the
#    fingerprints and the golden shapes are the integration suite's
#    (scripts/integration.sh).
#
# Shared infrastructure widens the set to every package, brocanth-cli
# included: a change to brocanth, brocanth-scaffold or brocanth-cli, or to
# Cargo.toml, Cargo.lock, mise.toml, mise.lock, rust-toolchain*,
# rustfmt.toml, clippy.toml, .cargo/, .config/ or scripts/. The gate says
# which file widened it.
#
# The steps, each over the set only:
#
#   fmt         cargo fmt --check, on the packages with a changed file
#   clippy      cargo clippy -p <set> --all-targets, default features
#   clippy-all  the same with --all-features
#   test        cargo nextest run -p <set>; it holds each crate's own goldens
#   doc         cargo test -p <set> --doc
#   scaffold    each crate of the set with a `scaffold` feature, alone
#               (as `mise run scaffold` does it)
#   database    scripts/database.sh <set ∩ DB_CRATES> (it needs Docker)
#   generated   scripts/generated.sh <set ∩ crates with generated units>;
#               never the CLI's units (the shapes and e2e)
#
# A step with nothing to do says so. The steps run one after another; at
# the end a table gives each step, its result and its time. The exit code
# is 1 when a step failed.
#
#   mise run gate
#
# Each step but `fmt` and `generated` takes the laptop's test slot
# (scripts/slot.sh) for itself and frees it after. `generated` takes the
# one `gen` slot instead: one generated step at a time on the laptop,
# beside one suite. Under `bash scripts/with-slot.sh mise run gate` the whole gate
# holds one slot, as before.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2
root=$PWD

all_steps="fmt clippy clippy-all test doc scaffold database generated"
base_ref=main
explicit=()
list_only=0
fail_fast=0
skip=""
only=""
while [ $# -gt 0 ]; do
  case "$1" in
    --base)
      [ $# -ge 2 ] || { echo "gate: --base needs a ref" >&2; exit 2; }
      base_ref=$2
      shift 2
      ;;
    --list) list_only=1; shift ;;
    --fail-fast) fail_fast=1; shift ;;
    --skip) skip=${2:-}; shift 2 ;;
    --only) only=${2:-}; shift 2 ;;
    -h | --help)
      sed -n '2,/^set -uo/p' "$0" | sed '$d; s/^# \{0,1\}//'
      exit 0
      ;;
    -*)
      echo "gate: unknown option $1" >&2
      echo "help: use --base <ref>, --list, --skip <steps>, --only <steps>, --fail-fast or crate names" >&2
      exit 2
      ;;
    *) explicit+=("$1"); shift ;;
  esac
done
for s in ${skip//,/ } ${only//,/ }; do
  case " $all_steps " in *" $s "*) ;; *)
    echo "gate: no step $s" >&2
    echo "help: the steps are: $all_steps" >&2
    exit 2
    ;;
  esac
done

# The changed files.
changed_file=$(mktemp "${TMPDIR:-/tmp}/brocanth-gate.XXXXXX")
trap 'rm -f "$changed_file"' EXIT
if [ ${#explicit[@]} -eq 0 ]; then
  base=$(git merge-base "$base_ref" HEAD 2>/dev/null) || {
    echo "gate: no merge-base between $base_ref and HEAD" >&2
    echo "help: pass --base <ref> with a ref that HEAD shares history with" >&2
    exit 2
  }
  {
    git diff --name-only "$base"...HEAD
    git diff --name-only HEAD
    git ls-files --others --exclude-standard
  } | sort -u >"$changed_file"
  echo "gate: the change since $(git rev-parse --short "$base") ($base_ref): $(wc -l <"$changed_file" | tr -d ' ') files" >&2
fi

# The set, from cargo metadata and the changed files. Prints "set <crate>",
# "why <crate> <reason>", "wide <reason>" and "fmt <crate>" lines.
metadata=$(cargo metadata --no-deps --format-version 1 --locked) || {
  echo "gate: cargo metadata failed" >&2
  exit 2
}
plan=$(printf '%s' "$metadata" | python3 -I -c '
import json, os, re, sys, glob

root, changed_path = sys.argv[1], sys.argv[2]
explicit = sys.argv[3:]
meta = json.load(sys.stdin)
pkgs = {p["name"]: p for p in meta["packages"]}
dirs = {name: os.path.relpath(os.path.dirname(p["manifest_path"]), root)
        for name, p in pkgs.items()}
CLI = "brocanth-cli"
WIDE_CRATES = {"brocanth", "brocanth-scaffold", CLI}
WIDE_FILES = re.compile(r"^(Cargo\.toml|Cargo\.lock|mise\.toml|mise\.lock|rust-toolchain.*"
                        r"|rustfmt\.toml|\.rustfmt\.toml|clippy\.toml|\.cargo/.*|\.config/.*|scripts/.*)$")

def owner(path):
    best = None
    for name, d in dirs.items():
        if path == d or path.startswith(d + "/"):
            if best is None or len(d) > len(dirs[best]):
                best = name
    return best

changed, wide = {}, []
if explicit:
    for name in explicit:
        if name not in pkgs:
            print(f"error {name}")
            sys.exit(0)
        changed[name] = "named"
else:
    for path in open(changed_path).read().split():
        name = owner(path)
        if name is None:
            if WIDE_FILES.match(path):
                wide.append(path)
            continue
        changed.setdefault(name, path)
        if name in WIDE_CRATES:
            wide.append(path)

for name, path in sorted(changed.items()):
    print(f"fmt {name}")
if wide:
    for path in sorted(set(wide)):
        print(f"wide {path}")
    for name in sorted(pkgs):
        print(f"set {name}")
    sys.exit(0)

# Reverse dependencies inside the workspace, every kind, never through the CLI.
rdeps = {name: set() for name in pkgs}
for name, p in pkgs.items():
    for d in p["dependencies"]:
        if d["name"] in pkgs and d["name"] != name:
            rdeps[d["name"]].add(name)
why = {}
for name, path in changed.items():
    why[name] = f"changed ({path})"
queue = [n for n in changed if n != CLI]
while queue:
    n = queue.pop()
    for r in sorted(rdeps[n]):
        if r == CLI or r in why:
            continue
        why[r] = f"depends on {n}"
        queue.append(r)

# Golden neighbours: a golden that holds a project with a changed crate in
# its Cargo.toml.
for name in sorted(changed):
    line = re.compile(r"^" + re.escape(name) + r" = ", re.M)
    for g in sorted(glob.glob(os.path.join(root, "crates/*/tests/golden/*.txt"))):
        owner_name = owner(os.path.relpath(g, root))
        if owner_name in (None, CLI) or owner_name in why:
            continue
        with open(g, encoding="utf-8", errors="replace") as f:
            if line.search(f.read()):
                why[owner_name] = f"golden neighbour of {name} ({os.path.relpath(g, root)})"

why.pop(CLI, None)
for name in sorted(why):
    print(f"set {name}")
    print(f"why {name} {why[name]}")
' "$root" "$changed_file" ${explicit[@]+"${explicit[@]}"})

if printf '%s\n' "$plan" | grep -q '^error '; then
  bad=$(printf '%s\n' "$plan" | sed -n 's/^error //p')
  echo "gate: $bad is not a workspace package" >&2
  echo "help: name a package from \`cargo metadata --no-deps\`, such as brocanth-robots" >&2
  exit 2
fi

set_crates=$(printf '%s\n' "$plan" | sed -n 's/^set //p')
fmt_crates=$(printf '%s\n' "$plan" | sed -n 's/^fmt //p')
wide=$(printf '%s\n' "$plan" | sed -n 's/^wide //p')

if [ -n "$wide" ]; then
  echo "gate: shared infrastructure changed, so the set is every package:" >&2
  printf '%s\n' "$wide" | sed 's/^/  /' >&2
else
  printf '%s\n' "$plan" | sed -n 's/^why /  /p' >&2
fi
count=$(printf '%s' "$set_crates" | grep -c . || true)
echo "gate: $count crate(s) in the set" >&2

if [ "$list_only" = 1 ]; then
  printf '%s\n' "$set_crates" | grep . || true
  exit 0
fi

packages=()
for c in $set_crates; do packages+=(-p "$c"); done

# The DB_CRATES of scripts/database.sh, and the crates with generated units
# (a test file that names testing::build, as scripts/generated.sh finds them).
db_crates=$(sed -n '/^DB_CRATES=(/,/^)/p' scripts/database.sh | sed '1d;$d' | tr ' ' '\n' | grep .)
gen_crates=$(grep -l 'testing::build' crates/*/tests/*.rs 2>/dev/null | cut -d/ -f2 | sort -u)
in_set() { printf '%s\n' "$set_crates" | grep -qx "$1"; }

step_fmt() {
  if [ -n "$wide" ]; then cargo fmt --all --check; return; fi
  [ -n "$fmt_crates" ] || { echo "gate: no Rust package changed"; return 0; }
  local args=()
  for c in $fmt_crates; do args+=(-p "$c"); done
  cargo fmt --check "${args[@]}"
}
step_clippy() {
  [ ${#packages[@]} -gt 0 ] || { echo "gate: no crate"; return 0; }
  cargo clippy "${packages[@]}" --all-targets --locked -- -D warnings
}
step_clippy_all() {
  [ ${#packages[@]} -gt 0 ] || { echo "gate: no crate"; return 0; }
  cargo clippy "${packages[@]}" --all-targets --all-features --locked -- -D warnings
}
step_test() {
  [ ${#packages[@]} -gt 0 ] || { echo "gate: no crate"; return 0; }
  # The CLI's shared outputs (its goldens, everything.txt, docs/modules)
  # follow from the whole registry and are blessed on main by the
  # integration suite. A widened set holds brocanth-cli, so a module
  # change would fail the two tests that read them. They run here only
  # when the change is to the generator itself, which blesses them in the
  # change (CLAUDE.md, "Tests").
  local filter=()
  if in_set brocanth-cli && ! grep -qE '^crates/brocanth-(cli|scaffold)/' "$changed_file"; then
    echo "gate: the CLI's shared-output tests are left to the integration suite"
    filter=(-E 'not (package(brocanth-cli) & (test(the_generator_writes_what_it_wrote_yesterday) | test(each_page_states_the_categories_conflicts_and_capabilities_of_its_manifest)))')
  fi
  cargo nextest run "${packages[@]}" --locked --no-tests=pass ${filter[@]+"${filter[@]}"} || return 1
  # A crate's dependencies reach the CLI, which links each module crate's
  # scaffold side and must not link the framework. Only the CLI's `lean`
  # test sees that, so a manifest change runs it even when the CLI is not
  # in the set (a table dependency on middleware's runtime once slipped
  # through this way).
  if ! in_set brocanth-cli && grep -qE '(^|/)Cargo\.toml$' "$changed_file"; then
    echo "gate: a manifest changed, so the CLI's lean test runs too"
    cargo nextest run -p brocanth-cli --test lean --locked
  fi
}
step_doc() {
  [ ${#packages[@]} -gt 0 ] || { echo "gate: no crate"; return 0; }
  cargo test "${packages[@]}" --doc --locked --no-fail-fast
}
step_scaffold() {
  local c ran=0
  for c in $set_crates; do
    [ -f "crates/$c/Cargo.toml" ] && grep -q '^scaffold *=' "crates/$c/Cargo.toml" || continue
    ran=1
    cargo test -p "$c" --no-default-features --features scaffold --lib --locked || return 1
  done
  [ "$ran" = 1 ] || echo "gate: no crate of the set has a scaffold feature"
  return 0
}
step_database() {
  local c pick=()
  for c in $db_crates; do in_set "$c" && pick+=("$c"); done
  [ ${#pick[@]} -gt 0 ] || { echo "gate: no crate of the set is in DB_CRATES"; return 0; }
  bash scripts/database.sh "${pick[@]}"
}
step_generated() {
  local c pick=()
  for c in $gen_crates; do
    [ "$c" = brocanth-cli ] && continue
    in_set "$c" && pick+=("$c")
  done
  [ ${#pick[@]} -gt 0 ] || { echo "gate: no crate of the set has generated units"; return 0; }
  # In the test slot, as many workers as the slot's fan-out
  # (BROCANTH_TEST_WORKERS), not half the cores.
  BROCANTH_GENERATED_JOBS=${BROCANTH_GENERATED_JOBS:-${BROCANTH_TEST_WORKERS:-}} \
    bash scripts/generated.sh "${pick[@]}"
}

wanted() {
  case ",$skip," in *",$1,"*) return 1 ;; esac
  [ -z "$only" ] && return 0
  case ",$only," in *",$1,"*) return 0 ;; esac
  return 1
}

# The slot per step, unless the caller holds one already.
# shellcheck source=scripts/slot.sh
. "$root/scripts/slot.sh"
per_step=0
[ -z "${BROCANTH_SLOT_HELD:-}" ] && per_step=1
# `generated` runs outside the slot: two workers, as the slot would give.
export BROCANTH_TEST_WORKERS=${BROCANTH_TEST_WORKERS:-2}
trap slot_release EXIT

results=()
failed=0
started=$(date +%s)
for step in $all_steps; do
  if ! wanted "$step" || { [ "$failed" = 1 ] && [ "$fail_fast" = 1 ]; }; then
    results+=("$step skipped 0")
    continue
  fi
  echo "==> gate: $step" >&2
  if [ "$per_step" = 1 ]; then
    case $step in
      fmt) ;;
      generated) slot_take gen || exit 2 ;;
      *) slot_take test || exit 2 ;;
    esac
  fi
  start=$(date +%s)
  if "step_${step//-/_}"; then
    result=ok
  else
    result=FAILED
    failed=1
  fi
  [ "$per_step" = 1 ] && slot_release
  results+=("$step $result $(($(date +%s) - start))")
done

echo
if [ -n "$wide" ]; then
  echo "gate: every package (shared infrastructure changed)"
else
  echo "gate: $count crate(s): $(printf '%s' "$set_crates" | tr '\n' ' ')"
fi
printf '%-11s %-7s %8s\n' step result time
for row in "${results[@]}"; do
  read -r step result secs <<<"$row"
  printf '%-11s %-7s %5dm%02ds\n' "$step" "$result" $((secs / 60)) $((secs % 60))
done
total=$(($(date +%s) - started))
printf '%-11s %-7s %5dm%02ds\n' total "$([ "$failed" = 1 ] && echo FAILED || echo ok)" $((total / 60)) $((total % 60))
exit "$failed"
