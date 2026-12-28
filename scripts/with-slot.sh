#!/usr/bin/env bash
# Run a test command while you hold a laptop-wide test slot.
#
#   bash scripts/with-slot.sh <command...>
#
# The laptop runs one test suite at a time (a load of 14 or less on 12
# cores). Every agent and every suite takes a slot first: `mise run gate`,
# `mise run test`, `mise run integration`, the watcher.
#
# A slot is a directory (mkdir is atomic) that holds the PID of its owner.
# A slot whose owner is gone is free again. The script waits while every
# slot is held or the 1-minute load is over the limit. It never kills a
# process.
#
# In the slot, the command gets 4 test threads (`NEXTEST_TEST_THREADS`,
# `RUST_TEST_THREADS`), or 2 when the load is over 6 as it starts
# (`BROCANTH_TEST_THREADS` sets the number), and 2 fan-out workers
# (`BROCANTH_TEST_WORKERS`).
#
# Settings (environment):
#   BROCANTH_LOCK_DIR   the directory of the slots and the io lock
#                       (default /tmp/claude-<uid>/brocanth-test-slots, the
#                       directory the agents' copies in /tmp use, so both
#                       share one set of slots)
#   BROCANTH_SLOTS      the number of slots (default: the file `slots` in
#                       the lock directory, else 1)
#   BROCANTH_LOAD_MAX   the 1-minute load over which a slot is not taken
#                       (default 10)
set -u
base=${BROCANTH_LOCK_DIR:-/tmp/claude-$(id -u)/brocanth-test-slots}
# A file `slots` in the lock directory sets the count for every copy of
# this script at once (the Load monitor writes it); the variable wins.
slots=${BROCANTH_SLOTS:-$(cat "$base/slots" 2>/dev/null || echo 1)}
load_max=${BROCANTH_LOAD_MAX:-10}
mkdir -p "$base" || exit 2
[ $# -gt 0 ] || {
  echo "with-slot: no command" >&2
  echo "help: bash scripts/with-slot.sh <command...>" >&2
  exit 2
}
# Inside a slot already (a gate or an integration round that takes the slot
# per step, called from a command that holds one): run, do not wait for a
# second slot that the caller itself blocks.
[ -z "${BROCANTH_SLOT_HELD:-}" ] || exec "$@"

load() {
  if [ -r /proc/loadavg ]; then
    awk '{ print int($1) }' /proc/loadavg
  else
    sysctl -n vm.loadavg | awk '{ print int($2) }'
  fi
}

while :; do
  for n in $(seq 1 "$slots"); do
    d="$base/slot-$n"
    if [ -d "$d" ]; then
      p=$(cat "$d/pid" 2>/dev/null)
      [ -n "$p" ] && kill -0 "$p" 2>/dev/null && continue
      rm -rf "$d"
    fi
    [ "$(load)" -le "$load_max" ] || continue
    if mkdir "$d" 2>/dev/null; then
      echo $$ >"$d/pid"
      trap 'rm -rf "$d"' EXIT
      echo "with-slot: slot $n at $(date +%H:%M)" >&2
      # 4 test threads on a quiet machine, 2 when the load is already over
      # 6 (another project's suite, a Docker build): one suite at 4
      # threads beside other work took the load past 14.
      threads=${BROCANTH_TEST_THREADS:-$([ "$(load)" -le 6 ] && echo 4 || echo 2)}
      export NEXTEST_TEST_THREADS=$threads RUST_TEST_THREADS=$threads BROCANTH_TEST_WORKERS=2
      export BROCANTH_SLOT_HELD=1
      echo "with-slot: $threads test threads" >&2
      "$@"
      exit $?
    fi
  done
  sleep 30
done
