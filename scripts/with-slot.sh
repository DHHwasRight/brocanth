#!/usr/bin/env bash
# Run a test command while you hold a laptop-wide test slot.
#
#   bash scripts/with-slot.sh <command...>
#   bash scripts/with-slot.sh --short <command...>
#
# The laptop runs one test suite at a time (a load of 14 or less on 12
# cores). Every agent and every suite takes a slot first: `mise run test`,
# a crate's tests, a bless. `mise run gate` and `mise run integration`
# take it themselves, one step at a time, and leave it free for their
# `generated` step.
#
# `--gen` takes the one slot of a `generated` step (gate.sh and
# integration.sh use it). `--short` takes the one short slot instead: for a job under about 5
# minutes (a crate's tests, a bless), so it does not wait behind a gate.
# Do not put a gate or a whole-workspace run there.
#
# A slot is a directory (mkdir is atomic) that holds the PID of its owner.
# A slot whose owner is gone is free again. The script waits while every
# slot is held or the 1-minute load is over the limit. It never kills a
# process. Inside a slot already (BROCANTH_SLOT_HELD), it runs at once.
#
# In a test slot, the command gets 4 test threads (`NEXTEST_TEST_THREADS`,
# `RUST_TEST_THREADS`), or 2 when the load is over 6 as it starts
# (`BROCANTH_TEST_THREADS` sets the number), and 2 fan-out workers
# (`BROCANTH_TEST_WORKERS`). The short slot gives 2 test threads.
#
# Settings (environment):
#   BROCANTH_LOCK_DIR   the directory of the slots and the io lock
#                       (default /tmp/claude-<uid>/brocanth-test-slots, the
#                       directory the agents' copies in /tmp use, so both
#                       share one set of slots)
#   BROCANTH_SLOTS      the number of test slots (default: the file `slots`
#                       in the lock directory, else 1)
#   BROCANTH_LOAD_MAX   the 1-minute load over which a test slot is not
#                       taken (default 10; the short slot allows 2 more)
set -u
lane=test
case ${1:-} in --short) lane=short; shift ;; --gen) lane=gen; shift ;; esac
[ $# -gt 0 ] || {
  echo "with-slot: no command" >&2
  echo "help: bash scripts/with-slot.sh [--short] <command...>" >&2
  exit 2
}
[ -z "${BROCANTH_SLOT_HELD:-}" ] || exec "$@"
# shellcheck source=scripts/slot.sh
. "$(dirname "$0")/slot.sh"
slot_take "$lane" || exit 2
trap slot_release EXIT
"$@"
exit $?
