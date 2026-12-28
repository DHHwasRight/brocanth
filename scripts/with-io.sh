#!/usr/bin/env bash
# Run a large file operation while you hold the laptop-wide io lock:
# a copy of a target directory, the deletion of a worktree or of a target.
#
#   bash scripts/with-io.sh <command...>
#
# macOS tracks and scans each file that a copy or a deletion touches, so
# these operations run one at a time.
#
# The lock is a directory (mkdir is atomic) that holds the PID of its
# owner. A lock whose owner is gone is free again. The script waits while
# the lock is held or the 1-minute load is over the limit. It never kills
# a process.
#
# Settings (environment): BROCANTH_LOCK_DIR and BROCANTH_LOAD_MAX, as in
# scripts/with-slot.sh.
set -u
base=${BROCANTH_LOCK_DIR:-/tmp/claude-$(id -u)/brocanth-test-slots}
load_max=${BROCANTH_LOAD_MAX:-10}
mkdir -p "$base" || exit 2
[ $# -gt 0 ] || {
  echo "with-io: no command" >&2
  echo "help: bash scripts/with-io.sh <command...>" >&2
  exit 2
}
d="$base/io-1"

load() {
  if [ -r /proc/loadavg ]; then
    awk '{ print int($1) }' /proc/loadavg
  else
    sysctl -n vm.loadavg | awk '{ print int($2) }'
  fi
}

while :; do
  if [ -d "$d" ]; then
    p=$(cat "$d/pid" 2>/dev/null)
    if [ -n "$p" ] && kill -0 "$p" 2>/dev/null; then
      sleep 20
      continue
    fi
    rm -rf "$d"
  fi
  if [ "$(load)" -le "$load_max" ] && mkdir "$d" 2>/dev/null; then
    echo $$ >"$d/pid"
    trap 'rm -rf "$d"' EXIT
    echo "with-io: lock at $(date +%H:%M)" >&2
    "$@"
    exit $?
  fi
  sleep 20
done
