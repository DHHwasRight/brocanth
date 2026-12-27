#!/usr/bin/env bash
# `mise run disk`: where the disk goes, and how many agents still fit. It
# reports only; it deletes nothing.
#
# 1. The free disk (`df -h /`).
# 2. The size of target/debug, target/generated and target/tmp in the main
#    checkout and in each agent worktree (.claude/worktrees/*/target).
# 3. Docker: the size of the colima data disk file against the space used
#    inside the VM, the count of dangling volumes, and the
#    `brocanth-linux-*` volumes of `mise run linux`. Each Docker call has a
#    time limit (BROCANTH_DISK_TIMEOUT, default 30 s): a busy Docker skips
#    its line and does not hang the report.
# 4. The `sccache --show-stats` summary, when sccache is on PATH.
# 5. The agents that fit: the free space / 17 GB (an agent's target), and
#    / 31 GB with a scoped `mise run generated` run.
#
# The numbers per agent were measured on 2026-12-27 (CLAUDE.md "Commands").
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2
# The main checkout: the common git directory's parent. In the main
# checkout it is this directory.
main=$(cd "$(git rev-parse --path-format=absolute --git-common-dir)/.." && pwd -P)
limit=${BROCANTH_DISK_TIMEOUT:-30}

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$*"; }

# within <seconds> <command...>: runs the command, and stops it when it
# takes longer. 124 after a stop, as timeout(1). The command runs in a
# process group of its own (`set -m`), and a stop ends that group, by the
# command's own PID: `colima ssh` leaves an ssh child that holds the pipe
# of a `$(...)` open after its parent ends.
within() {
  local secs=$1 pid end
  shift
  end=$((SECONDS + secs))
  set -m
  "$@" &
  pid=$!
  set +m
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$SECONDS" -ge "$end" ]; then
      kill -TERM -- "-$pid" 2>/dev/null
      wait "$pid" 2>/dev/null
      return 124
    fi
    sleep 0.2
  done
  wait "$pid"
}

size() { [ -e "$1" ] && du -sh "$1" 2>/dev/null | cut -f1 || echo -; }

section "disk"
df -h / | awk 'NR == 2 { print "free " $4 " of " $2 " (" $5 " used)" }'
free_gb=$(df -k / | awk 'NR == 2 { print int($4 / 1048576) }')

# du counts a copy-on-write clone (an agent's seed) in full: the sum can
# be more than the disk lost.
section "target directories (debug, generated, tmp)"
printf '%-40s %8s %10s %8s\n' checkout debug generated tmp
row() {
  local name=$1 t=$2/target
  printf '%-40s %8s %10s %8s\n' "$name" "$(size "$t/debug")" "$(size "$t/generated")" "$(size "$t/tmp")"
}
row main "$main"
for w in "$main"/.claude/worktrees/*/; do
  [ -d "$w" ] || continue
  w=${w%/}
  [ -L "$w" ] && continue # ../zod, a link beside the worktrees
  row "${w##*/}" "$w"
done

section "docker"
if ! command -v docker >/dev/null; then
  say "skipped: docker is not on PATH"
elif ! within "$limit" docker info >/dev/null 2>&1; then
  say "skipped: Docker does not answer in ${limit}s"
else
  colima_home=${COLIMA_HOME:-}
  if [ -z "$colima_home" ]; then
    for d in "$HOME/.colima" "${XDG_CONFIG_HOME:-$HOME/.config}/colima"; do
      [ -d "$d/_lima" ] && colima_home=$d && break
    done
  fi
  disk="$colima_home/_lima/_disks/colima/datadisk"
  if [ -n "$colima_home" ] && [ -f "$disk" ] && command -v colima >/dev/null; then
    say "colima data disk file: $(size "$disk") on the Mac (it grows, and does not shrink by itself)"
    used=$(within "$limit" colima ssh -- df -h /var/lib/docker 2>/dev/null | awk 'NR == 2 { print $3 " used of " $2 }')
    say "inside the VM (/var/lib/docker): ${used:-skipped, colima ssh did not answer in ${limit}s}"
  else
    say "colima: no data disk found (not colima, or COLIMA_HOME unset)"
  fi
  dangling=$(within "$limit" docker volume ls -q --filter dangling=true 2>/dev/null | wc -l | tr -d ' ')
  say "dangling volumes: $dangling (docker volume prune removes them)"
  linux=$(within "$limit" docker volume ls -q --filter name=brocanth-linux 2>/dev/null)
  if [ -z "$linux" ]; then
    say "brocanth-linux volumes: none"
  else
    say "brocanth-linux volumes (mise run linux; --clean removes a worktree's):"
    # The sizes come from `docker system df -v`, which can be slow.
    # Its volume rows read: name, links, size.
    sizes=$(within "$limit" docker system df -v 2>/dev/null)
    for v in $linux; do
      s=$(awk -v v="$v" '$1 == v && NF == 3 { print $3 }' <<<"$sizes")
      owner=$(within "$limit" docker volume inspect -f '{{index .Labels "brocanth.linux"}}' "$v" 2>/dev/null)
      printf '  %-36s %8s  %s\n' "$v" "${s:-?}" "${owner:-}"
    done
  fi
fi

section "sccache"
if command -v sccache >/dev/null; then
  within "$limit" sccache --show-stats 2>/dev/null \
    | grep -E '^(Compile requests|Cache hits|Cache misses|Cache size|Max cache size)' \
    || say "skipped: sccache did not answer in ${limit}s"
else
  say "not on PATH"
fi

section "agents that fit"
say "$((free_gb / 17)) at 17 GB each (a target directory), $((free_gb / 31)) at 31 GB each (with a scoped generated run), on $free_gb GB free"
