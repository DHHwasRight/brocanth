#!/usr/bin/env bash
# `mise run integration [-- options] [<ref>]`: the integration suite. It
# checks what the module gate (scripts/gate.sh) leaves out: the CLI, which
# links every module, and the checks over the whole workspace. It runs
# after a merge, on main, most often from the watcher
# (scripts/integrate-watch.sh), not before a merge.
#
#   scripts/integration.sh                 the commit at HEAD
#   scripts/integration.sh <ref>           check out <ref> (detached) first;
#                                          the tree must be clean
#   scripts/integration.sh --only a,b      run only these steps
#   scripts/integration.sh --skip a,b      skip these steps
#   scripts/integration.sh --linux         add the `linux` step
#   scripts/integration.sh --commit-shared commit what `shared` writes
#   scripts/integration.sh --units "u..."  the `generated` step runs only
#                                          these units
#   scripts/integration.sh --bisect        for `git bisect run`: put the
#                                          tree back at the end, exit 0, 1
#                                          or 125 (see below)
#
# The steps, in order:
#
#   shared     scripts/bless-shared.sh: write again the outputs that follow
#              from the whole registry (the CLI goldens, `everything.txt`,
#              the Absent lines, the CLI's revisions.toml, the tables of
#              docs/modules/). Each later step sees the blessed tree. With
#              --commit-shared the changes become a commit on HEAD.
#   fmt        cargo fmt --all --check
#   lint       mise run lint (clippy on the workspace, default and every
#              feature)
#   cli        cargo nextest run -p brocanth-cli: the CLI's tests, its
#              goldens, the fingerprints and the README checks
#   workspace  cargo nextest run on every other package: each module
#              crate's goldens against the neighbours on main
#   doc        cargo test --workspace --doc
#   scaffold   mise run scaffold (each module crate's scaffold side alone)
#   database   mise run database (needs Docker)
#   generated  mise run generated: every generated unit, the golden shapes
#              and the CLI's end-to-end units included
#   linux      mise run linux, only with --linux
#
# Each step runs, also after a failure. The result goes to
# target/integration/<sha>.json: the commit, the start and the end, and
# per step its result, its time and its log (target/integration/<sha>/).
# For a failed `generated` step, the failed units too. The exit code is 1
# when a step failed.
#
# With --bisect, a run is one probe of `git bisect run`: the tree is reset
# to HEAD at the end, and the exit code is 0 (good), 1 (bad) or 125 (skip:
# the `shared` step failed although it was not asked for, so this commit
# cannot say). Run it in the laptop's test slot:
#
#   bash scripts/with-slot.sh mise run integration
set -uo pipefail

# The helper scripts come from this script's directory, and the checkout
# is its parent or BROCANTH_ROOT: the watcher runs a copy of these scripts
# on older commits during a bisect.
here=$(cd "$(dirname "$0")" && pwd)
cd "${BROCANTH_ROOT:-$here/..}" || exit 2
# `git bisect run` passes GIT_DIR and the other repository variables to
# the probe. A test that runs git in a project of its own (the CLI's
# upgrade tests run `git init`, `add -A`, `commit`) then wrote into this
# checkout's index and work tree. Every git below finds the repository
# from the current directory instead.
# shellcheck disable=SC2046 # one variable name per word
unset $(git rev-parse --local-env-vars)

all_steps="shared fmt lint cli workspace doc scaffold database generated linux"
only=""
skip=""
linux=0
commit_shared=0
bisect=0
units=""
ref=""
while [ $# -gt 0 ]; do
  case "$1" in
    --only) only=${2:-}; shift 2 ;;
    --skip) skip=${2:-}; shift 2 ;;
    --linux) linux=1; shift ;;
    --commit-shared) commit_shared=1; shift ;;
    --units) units=${2:-}; shift 2 ;;
    --bisect) bisect=1; shift ;;
    -h | --help)
      sed -n '2,/^set -uo/p' "$0" | sed '$d; s/^# \{0,1\}//'
      exit 0
      ;;
    -*)
      echo "integration: unknown option $1" >&2
      echo "help: see scripts/integration.sh --help" >&2
      exit 2
      ;;
    *) ref=$1; shift ;;
  esac
done
for s in ${skip//,/ } ${only//,/ }; do
  case " $all_steps " in *" $s "*) ;; *)
    echo "integration: no step $s" >&2
    echo "help: the steps are: $all_steps" >&2
    exit 2
    ;;
  esac
done

if [ -n "$ref" ]; then
  want=$(git rev-parse --verify -q "$ref^{commit}") || {
    echo "integration: $ref is not a commit" >&2
    exit 2
  }
  if [ "$want" != "$(git rev-parse HEAD)" ]; then
    if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
      echo "integration: the tree has changes; it cannot check out $ref" >&2
      echo "help: run it in a clean worktree, such as the watcher's (scripts/integrate-watch.sh)" >&2
      exit 2
    fi
    git checkout -q --detach "$want" || exit 2
    echo "integration: checked out $(git rev-parse --short HEAD)" >&2
  fi
fi

sha=$(git rev-parse HEAD)
out=target/integration
logs="$out/$sha"
mkdir -p "$logs"
[ "$bisect" = 1 ] && trap 'git reset -q --hard HEAD' EXIT

wanted() {
  [ "$1" = linux ] && [ "$linux" = 0 ] && [ -z "$only" ] && return 1
  case ",$skip," in *",$1,"*) return 1 ;; esac
  [ -z "$only" ] && return 0
  case ",$only," in *",$1,"*) return 0 ;; esac
  return 1
}

step_shared() {
  if [ "$commit_shared" = 1 ]; then
    bash "$here/bless-shared.sh" --commit
  else
    bash "$here/bless-shared.sh"
  fi
}
step_fmt() { cargo fmt --all --check; }
step_lint() { mise run lint; }
step_cli() { cargo nextest run -p brocanth-cli --locked --no-fail-fast; }
step_workspace() {
  cargo nextest run --workspace --exclude brocanth-cli --locked --no-fail-fast
}
step_doc() { cargo test --workspace --doc --locked --no-fail-fast; }
step_scaffold() { mise run scaffold; }
step_database() { mise run database; }
step_generated() {
  # shellcheck disable=SC2086 # one unit per word
  BROCANTH_GENERATED_JOBS=${BROCANTH_GENERATED_JOBS:-${BROCANTH_TEST_WORKERS:-}} \
    bash "$here/generated.sh" $units
}
step_linux() { mise run linux; }

export NEXTEST_PROFILE=ci
# with-slot.sh runs a step as `bash -c step_<name>`, so the steps and what
# they read go to the child shell.
export here commit_shared units
# `generated` runs outside the slot: two workers, as the slot would give.
export BROCANTH_TEST_WORKERS=${BROCANTH_TEST_WORKERS:-2}
for f in $all_steps; do export -f "step_$f"; done
started=$(date +%s)
rows=()
failed=0
shared_failed=0
for step in $all_steps; do
  wanted "$step" || continue
  echo "==> integration: $step" >&2
  start=$(date +%s)
  # Each step but `generated` takes the test slot for itself; `generated`
  # takes the one `gen` slot, so it runs beside an agent's gate but never
  # beside another generated step. Inside a slot already
  # (`with-slot.sh mise run integration`), with-slot.sh runs at once.
  if [ "$step" = generated ]; then
    run=(bash "$here/with-slot.sh" --gen bash -c "step_$step")
  else
    run=(bash "$here/with-slot.sh" bash -c "step_$step")
  fi
  if "${run[@]}" >"$logs/$step.log" 2>&1; then
    result=ok
  else
    result=failed
    failed=1
    [ "$step" = shared ] && shared_failed=1
  fi
  secs=$(($(date +%s) - start))
  printf '%-10s %-7s %5dm%02ds\n' "$step" "$result" $((secs / 60)) $((secs % 60)) >&2
  rows+=("$step $result $secs")
done

# The failed generated units, from the list scripts/generated.sh prints.
failed_units=""
if [ -f "$logs/generated.log" ]; then
  failed_units=$(sed -n '/^generated: these units failed:/,$p' "$logs/generated.log" | sed -n 's/^  //p' | tr '\n' ' ')
fi
shared_commit=""
if [ -f "$logs/shared.log" ]; then
  shared_commit=$(sed -n 's/^bless-shared: committed \([0-9a-f]*\) on .*/\1/p' "$logs/shared.log")
fi

python3 -I - "$out/$sha.json" "$sha" "$started" "$(date +%s)" "$failed_units" "$shared_commit" "$logs" "${rows[@]}" <<'EOF'
import json, sys
path, sha, started, ended, units, shared, logs, *rows = sys.argv[1:]
steps = []
for row in rows:
    name, result, secs = row.split()
    step = {"name": name, "result": result, "secs": int(secs), "log": f"{logs}/{name}.log"}
    if name == "generated" and units.strip():
        step["failed_units"] = units.split()
    if name == "shared" and shared:
        step["commit"] = shared
    steps.append(step)
json.dump({"sha": sha, "started": int(started), "ended": int(ended),
           "result": "failed" if any(s["result"] != "ok" for s in steps) else "ok",
           "steps": steps}, open(path, "w"), indent=2)
EOF

echo >&2
echo "integration: $(git rev-parse --short "$sha"): $( [ "$failed" = 1 ] && echo FAILED || echo ok ) in $(($(date +%s) - started))s; $out/$sha.json" >&2
if [ "$bisect" = 1 ]; then
  # The shared step failed and was not the one asked for: this commit
  # cannot say whether the asked step passes.
  if [ "$shared_failed" = 1 ] && [ "$only" != shared ]; then exit 125; fi
  exit "$failed"
fi
exit "$failed"
