# shellcheck shell=bash
# The laptop-wide test slots, as functions. Sourced by scripts/with-slot.sh
# and scripts/gate.sh; read with-slot.sh for the rules.
#
#   slot_take test    one of the test slots (the file `slots` sets how many)
#   slot_take short   the one short slot: a job under about 5 minutes (a
#                     crate's tests, a bless), so it does not wait behind
#                     a 35-minute gate; it always gets 2 test threads
#   slot_take gen     the one slot of a `generated` step (a gate's or an
#                     integration round's): one at a time on the laptop,
#                     beside one suite; three at once took the load to 20
#   slot_release      frees the slot this shell took, and only that one
#
# A slot is a directory (mkdir is atomic) that holds the PID of its owner;
# a slot whose owner is gone is free again. slot_take waits while every
# slot of its lane is held or the 1-minute load is over the limit. Nothing
# here kills a process.

slot_base=${BROCANTH_LOCK_DIR:-/tmp/claude-$(id -u)/brocanth-test-slots}
slot_dir=""

slot_load() {
  if [ -r /proc/loadavg ]; then
    awk '{ print int($1) }' /proc/loadavg
  else
    sysctl -n vm.loadavg | awk '{ print int($2) }'
  fi
}

slot_take() {
  local lane=${1:-test} names n d p max threads workers
  mkdir -p "$slot_base" || return 2
  while :; do
    if [ "$lane" = short ] || [ "$lane" = gen ]; then
      names="$lane-1"
      max=$((${BROCANTH_LOAD_MAX:-$(cat "$slot_base/load_max" 2>/dev/null || echo 10)} + 2))
    else
      n=${BROCANTH_SLOTS:-$(cat "$slot_base/slots" 2>/dev/null || echo 1)}
      names=$(seq -f 'slot-%g' 1 "$n")
      max=${BROCANTH_LOAD_MAX:-$(cat "$slot_base/load_max" 2>/dev/null || echo 10)}
    fi
    for name in $names; do
      d="$slot_base/$name"
      if [ -d "$d" ]; then
        p=$(cat "$d/pid" 2>/dev/null)
        [ -n "$p" ] && kill -0 "$p" 2>/dev/null && continue
        rm -rf "$d"
      fi
      [ "$(slot_load)" -le "$max" ] || continue
      if mkdir "$d" 2>/dev/null; then
        echo $$ >"$d/pid"
        slot_dir=$d
        # 4 test threads on a quiet machine, 2 when the load is already
        # over 6, and 2 always in the short lane: one suite at 4 threads
        # beside other work took the load past 14.
        if [ "$lane" = short ] || [ "$lane" = gen ]; then
          threads=2
        else
          threads=${BROCANTH_TEST_THREADS:-$([ "$(slot_load)" -le 6 ] && echo 4 || echo 2)}
        fi
        # A generated step builds projects: one worker in the gen lane, so
        # it and a suite's compile stay under the load target (two workers
        # beside a suite took it to 16).
        workers=2
        [ "$lane" = gen ] && workers=1
        export NEXTEST_TEST_THREADS=$threads RUST_TEST_THREADS=$threads BROCANTH_TEST_WORKERS=$workers
        export BROCANTH_SLOT_HELD=1
        echo "with-slot: $name at $(date +%H:%M), $threads test threads" >&2
        return 0
      fi
    done
    if [ "$lane" = short ]; then sleep 10; else sleep 30; fi
  done
}

slot_release() {
  [ -n "$slot_dir" ] && rm -rf "$slot_dir"
  slot_dir=""
  unset BROCANTH_SLOT_HELD
}
