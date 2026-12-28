#!/usr/bin/env bash
# `mise run integrate-watch [-- options]`: runs the integration suite
# (scripts/integration.sh) on each new commit of main, after the merges.
# Start it in a terminal of its own; Ctrl-C stops it.
#
#   scripts/integrate-watch.sh                  poll main every 5 minutes
#   scripts/integrate-watch.sh --once           one round, then exit
#   scripts/integrate-watch.sh --interval 600   poll every 600 s
#   scripts/integrate-watch.sh --branch <ref>   watch <ref>, not main
#   scripts/integrate-watch.sh --last-green <sha>
#                                               the newest commit known to
#                                               pass (default: the record
#                                               of the last green run)
#   scripts/integrate-watch.sh --only a,b       pass --only to the suite
#   scripts/integrate-watch.sh --linux          pass --linux to the suite
#   scripts/integrate-watch.sh --no-land        keep the bless commit on a
#                                               branch; do not move main
#
# Each round:
#
# 1. It reads the newest commit of the branch. A commit it already
#    checked is skipped.
# 2. In its own worktree (BROCANTH_INTEGRATION_WORKTREE, default
#    .claude/worktrees/integration beside the agents' worktrees), detached
#    at that commit, it runs the suite with --commit-shared; each step
#    but `generated` takes the laptop's test slot (scripts/with-slot.sh). The first round seeds
#    the worktree's target/ with a copy-on-write clone of main's, through
#    scripts/with-io.sh.
# 3. Green: the commit becomes the last green one. When the `shared` step
#    made a bless commit, the watcher lands it on main with a fast-forward
#    (`git merge --ff-only` in main's checkout; it refuses when main moved
#    or the checkout has changes in those files). With --no-land, or when
#    the fast-forward is refused, the commit stays on the branch
#    integration/shared-<sha> and the watcher prints the command to land
#    it.
# 4. Red: for each failed step, it bisects the commits since the last
#    green one (`git bisect run`, that step alone, with the shared outputs
#    blessed at each probe, so a stale golden never counts), and prints the
#    first bad commit and the step. A failed `generated` step bisects only
#    its failed units. The result also goes to
#    target/integration/<sha>.bisect in the worktree.
#
# It never pushes, and never kills a process. The state is in the
# worktree's target/integration/ (checked/<sha>, <sha>.json) and, for the
# last green commit, in <git common dir>/brocanth-integration-last-green.
set -uo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
common=$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir) || exit 2
main_root=$(dirname "$common")
wt=${BROCANTH_INTEGRATION_WORKTREE:-$main_root/.claude/worktrees/integration}

once=0
interval=300
branch=main
last_green_arg=""
only=""
linux=0
land=1
round=""
while [ $# -gt 0 ]; do
  case "$1" in
    --once) once=1; shift ;;
    --interval) interval=${2:-300}; shift 2 ;;
    --branch) branch=${2:-main}; shift 2 ;;
    --last-green) last_green_arg=${2:-}; shift 2 ;;
    --only) only=${2:-}; shift 2 ;;
    --linux) linux=1; shift ;;
    --no-land) land=0; shift ;;
    --round) round=${2:-}; shift 2 ;;
    -h | --help)
      sed -n '2,/^set -uo/p' "$0" | sed '$d; s/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "integrate-watch: unknown option $1" >&2
      echo "help: see scripts/integrate-watch.sh --help" >&2
      exit 2
      ;;
  esac
done

say() { echo "integrate-watch: $*" >&2; }
state="$wt/target/integration"
# The last green commit lives beside the git directory, not in the target,
# so a deletion of the target for disk keeps the bisect's anchor.
green_file="$common/brocanth-integration-last-green"

# The worktree, made once, and its target seeded from main's.
prepare() {
  if [ ! -e "$wt/.git" ]; then
    say "making the worktree $wt"
    git -C "$repo" worktree add -q --detach "$wt" "$1" || return 1
  fi
  if [ ! -d "$wt/target/debug" ] && [ -d "$main_root/target/debug" ]; then
    say "seeding $wt/target from $main_root/target (copy-on-write)"
    mkdir -p "$wt/target"
    bash "$here/with-io.sh" cp -c -R "$main_root/target/debug" "$wt/target/debug"
    [ -d "$main_root/target/generated" ] &&
      bash "$here/with-io.sh" cp -c -R "$main_root/target/generated" "$wt/target/generated"
  fi
  mkdir -p "$state/checked" "$state/bin"
  # The scripts a bisect runs on older commits: this version, outside the
  # tree, so a checkout does not change them.
  cp "$here/integration.sh" "$here/bless-shared.sh" "$here/generated.sh" "$here/with-slot.sh" "$here/slot.sh" "$state/bin/"
}

# One round on one commit (the watcher calls itself with --round; the
# steps take the test slot one at a time).
run_round() {
  local sha=$1 args=() json rc
  cd "$wt" || return 2
  git checkout -q --detach "$sha" || return 2
  [ -n "$only" ] && args+=(--only "$only")
  [ "$linux" = 1 ] && args+=(--linux)
  BROCANTH_ROOT="$wt" bash "$state/bin/integration.sh" --commit-shared "${args[@]}"
  rc=$?
  json="$state/$sha.json"
  [ -f "$json" ] || { say "no result file for $sha"; return 2; }
  touch "$state/checked/$sha"

  if [ "$rc" -eq 0 ]; then
    echo "$sha" >"$green_file"
    say "$(git log -1 --format='%h %s' "$sha"): green"
    land_shared "$sha" "$json"
    return 0
  fi

  local last_green failed step units
  last_green=${last_green_arg:-$(cat "$green_file" 2>/dev/null)}
  failed=$(python3 -I -c 'import json,sys; print(" ".join(s["name"] for s in json.load(open(sys.argv[1]))["steps"] if s["result"] != "ok"))' "$json")
  say "$(git log -1 --format='%h %s' "$sha"): failed steps: $failed"
  # Leave the bless commit out of the bisect: probe the merged commits.
  git checkout -q --detach "$sha"
  if [ -z "$last_green" ]; then
    say "no green commit is known, so there is nothing to bisect"
    say "help: pass --last-green <sha> with a commit that passed"
    return 1
  fi
  if ! git merge-base --is-ancestor "$last_green" "$sha"; then
    say "the last green commit $last_green is not an ancestor of $sha; nothing to bisect"
    return 1
  fi
  : >"$state/$sha.bisect"
  for step in $failed; do
    units=""
    [ "$step" = generated ] && units=$(python3 -I -c 'import json,sys; print(" ".join(next((s.get("failed_units", []) for s in json.load(open(sys.argv[1]))["steps"] if s["name"] == "generated"), [])))' "$json")
    bisect_step "$sha" "$last_green" "$step" "$units"
  done
  say "the first bad commit of each failed step:"
  sed 's/^/  /' "$state/$sha.bisect" >&2
  return 1
}

# Bisects one failed step between the last green commit and sha.
bisect_step() {
  local sha=$1 good=$2 step=$3 units=$4 count first steps args=()
  count=$(git rev-list --count "$good..$sha")
  if [ "$count" -eq 1 ]; then
    first=$sha
  else
    steps=$step
    [ "$step" != shared ] && steps="shared,$step"
    args=(--bisect --only "$steps")
    [ -n "$units" ] && args+=(--units "$units")
    say "bisecting $step over $count commits ($(git rev-parse --short "$good")..$(git rev-parse --short "$sha"))"
    git bisect reset >/dev/null 2>&1
    git bisect start "$sha" "$good" >/dev/null || return 1
    BROCANTH_ROOT="$wt" git bisect run bash "$state/bin/integration.sh" "${args[@]}" \
      >"$state/$sha.bisect-$step.log" 2>&1
    # Git 2.4x prints "is the first bad commit", newer ones "is the first 'bad' commit".
    first=$(sed -n "s/^\([0-9a-f]\{40\}\) is the first '\{0,1\}bad'\{0,1\} commit\$/\1/p" "$state/$sha.bisect-$step.log" | head -1)
    git bisect reset >/dev/null 2>&1
    git checkout -q --detach "$sha"
  fi
  if [ -n "$first" ]; then
    echo "$step: $(git log -1 --format='%h %s' "$first")${units:+ (units: $units)}" >>"$state/$sha.bisect"
  else
    echo "$step: the bisect found no first bad commit; see $state/$sha.bisect-$step.log" >>"$state/$sha.bisect"
  fi
}

# Lands the shared bless commit on main by a fast-forward, or keeps it on
# a branch.
land_shared() {
  local sha=$1 json=$2 commit name main_wt
  commit=$(python3 -I -c 'import json,sys; print(next((s.get("commit", "") for s in json.load(open(sys.argv[1]))["steps"] if s["name"] == "shared"), ""))' "$json")
  [ -n "$commit" ] || return 0
  commit=$(git rev-parse "$commit")
  name="integration/shared-$(git rev-parse --short "$sha")"
  git branch -f -q "$name" "$commit"
  if [ "$land" = 0 ] || [ "$branch" != main ]; then
    say "the shared outputs are blessed on $name"
    say "help: land it with \`git merge --ff-only $name\` on main"
    return 0
  fi
  main_wt=$(git worktree list --porcelain | awk '/^worktree /{w=substr($0, 10)} /^branch refs\/heads\/main$/{print w}')
  if [ "$(git rev-parse main)" != "$sha" ]; then
    say "main moved past $(git rev-parse --short "$sha"); the bless stays on $name and the next round blesses again"
  elif [ -n "$main_wt" ] && git -C "$main_wt" merge --ff-only -q "$commit"; then
    say "landed the shared bless $(git rev-parse --short "$commit") on main (fast-forward in $main_wt)"
    echo "$commit" >"$green_file"
    touch "$state/checked/$commit"
  elif [ -z "$main_wt" ] && git update-ref refs/heads/main "$commit" "$sha"; then
    say "landed the shared bless $(git rev-parse --short "$commit") on main"
    echo "$commit" >"$green_file"
    touch "$state/checked/$commit"
  else
    say "the fast-forward of main was refused; the bless stays on $name"
    say "help: land it with \`git merge --ff-only $name\` in main's checkout"
  fi
}

if [ -n "$round" ]; then
  run_round "$round"
  exit $?
fi

while :; do
  if [ "$branch" = main ] && [ -n "${BROCANTH_INTEGRATION_REMOTE:-}" ]; then
    git -C "$repo" fetch -q origin main && branch_ref=origin/main
  fi
  sha=$(git -C "$repo" rev-parse --verify -q "${branch_ref:-$branch}^{commit}") || {
    say "no branch $branch"
    exit 2
  }
  if [ -e "$state/checked/$sha" ]; then
    [ "$once" = 1 ] && { say "$(git -C "$repo" rev-parse --short "$sha") was checked already"; exit 0; }
    sleep "$interval"
    continue
  fi
  prepare "$sha" || exit 2
  say "checking $(git -C "$repo" log -1 --format='%h %s' "$sha")"
  pass=(--round "$sha" --branch "$branch")
  [ -n "$last_green_arg" ] && pass+=(--last-green "$last_green_arg")
  [ -n "$only" ] && pass+=(--only "$only")
  [ "$linux" = 1 ] && pass+=(--linux)
  [ "$land" = 0 ] && pass+=(--no-land)
  # The round takes the test slot per step (scripts/integration.sh), not
  # for its whole length: its `generated` step runs beside an agent's gate.
  bash "$0" "${pass[@]}"
  rc=$?
  [ "$once" = 1 ] && exit "$rc"
  # A given --last-green is for the first round; the record follows.
  last_green_arg=""
  sleep "$interval"
done
