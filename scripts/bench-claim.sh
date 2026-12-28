#!/usr/bin/env bash
# The claim benchmark: the measurement that settles `max_claim_batch`
# (crates/brocanth-queue/docs/DECISIONS.md Part 5).
#
# For each batch size and each count of concurrent claimers, it measures
# the claim statement of `brocanth-queue-postgres` with pgbench: p50 and
# p99 latency of one claim, claimed rows per second, and WAL bytes per
# claimed row.
#
# 1. It starts its own Postgres 16 container: the image digest of
#    scripts/database.sh, a name unique to the run, a free port on
#    127.0.0.1. A trap removes the container on exit, failure or Ctrl-C.
# 2. It applies crates/brocanth-queue-postgres/src/schema.sql, the DDL
#    that `migrate` runs.
# 3. It reads the claim statement out of
#    crates/brocanth-queue-postgres/src/lib.rs (`fn claim`), so it
#    measures the SQL the crate runs and not a copy that can drift.
# 4. Per cell: it empties `queue_bulk`, seeds the jobs, vacuums,
#    checkpoints, then runs the pgbench of the container (docker exec;
#    nothing is installed on the host).
# 5. It writes results.csv, results.md and claim.sql to
#    target/bench-claim/<time>/.
#
# Usage:
#   scripts/bench-claim.sh           the full matrix (7 batch sizes x 4)
#   scripts/bench-claim.sh --quick   2 batch sizes x 2, a smoke check only
#
# It must run alone: other work on the machine moves the latency. It
# refuses to start when the 1-minute load is over 4 (8 for --quick,
# whose numbers do not count).
#
# Variables:
#   BENCH_BATCHES   batch sizes        (default "1 8 16 32 64 128 256")
#   BENCH_CLAIMERS  concurrent claims  (default "1 4 8 16")
#   BENCH_ROWS      claimed rows a cell aims for (default 250000)
#   BENCH_MIN_CLAIMS  claims per claimer, at least (default 100)
#   BENCH_MAX_CLAIMS  claims per claimer, at most  (default 20000)
#   BENCH_BACKLOG   jobs left in the queue at the end of a cell
#                   (default 100000), so the last claim sees a deep queue
#   BENCH_KEEP=1    keep the container; remove it with `docker rm -f -v`
#
# It needs Docker and python3 (to find a free port).
set -euo pipefail

cd "$(dirname "$0")/.."

# Bump with scripts/database.sh: the same image, by digest.
pg_image=postgres@sha256:8c56a5f8982cf54400049fdfa1887ac6c3894f9a3c2e1c96646a69a7b9751084 # 16.16

say() { echo "bench-claim: $*" >&2; }
fail() {
  say "$1"
  [ -n "${2:-}" ] && echo "help: $2" >&2
  exit 1
}

quick=0
case "${1:-}" in
  "") ;;
  --quick) quick=1 ;;
  *) fail "unknown option $1" "use no option for the full matrix, or --quick for a smoke check" ;;
esac

if [ "$quick" = 1 ]; then
  batches=${BENCH_BATCHES:-"8 64"}
  claimers=${BENCH_CLAIMERS:-"1 4"}
  target_rows=${BENCH_ROWS:-5000}
  min_claims=${BENCH_MIN_CLAIMS:-20}
  max_claims=${BENCH_MAX_CLAIMS:-500}
  backlog=${BENCH_BACKLOG:-5000}
  max_load=8
else
  batches=${BENCH_BATCHES:-"1 8 16 32 64 128 256"}
  claimers=${BENCH_CLAIMERS:-"1 4 8 16"}
  target_rows=${BENCH_ROWS:-250000}
  min_claims=${BENCH_MIN_CLAIMS:-100}
  max_claims=${BENCH_MAX_CLAIMS:-20000}
  backlog=${BENCH_BACKLOG:-100000}
  max_load=4
fi

# The 1-minute load average, on macOS and on Linux.
load1() {
  if [ -r /proc/loadavg ]; then
    cut -d' ' -f1 /proc/loadavg
  else
    sysctl -n vm.loadavg | tr -d '{}' | awk '{print $1}'
  fi
}
load=$(load1)
if awk -v l="$load" -v m="$max_load" 'BEGIN { exit !(l > m) }'; then
  fail "the 1-minute load is $load, over $max_load" \
    "this benchmark must run alone: stop the builds, tests and containers on this machine, wait for the load to fall, then run again"
fi

command -v docker >/dev/null || fail "docker is not on PATH" "install Docker (or colima) and start it"
docker info >/dev/null 2>&1 || fail "Docker does not answer" "start Docker (or colima), then run again"

# --- The claim statement, read from the crate ---------------------------
#
# The lines of the `format!` string in `fn claim`, from `WITH picked AS`
# to `RETURNING ...`. Each line loses its quotes and its trailing `\`.
# The bind parameters become pgbench variables, which `-M prepared`
# sends as bind parameters again, as sqlx does.
lib=crates/brocanth-queue-postgres/src/lib.rs
claim_sql=$(awk '
  /async fn claim\(&self/ { in_fn = 1 }
  in_fn && /"WITH picked AS \(/ { on = 1 }
  on {
    line = $0
    sub(/^[ \t]*"?/, "", line)
    sub(/"[ \t]*$/, "", line)
    sub(/[ \t]*\\$/, "", line)
    printf "%s ", line
  }
  on && /j\.lease_token, j\.available_at"/ { exit }
' "$lib")
claim_sql=$(echo "$claim_sql" | tr -s ' ' | sed -e 's/{table}/queue_bulk/g' \
  -e 's/\$1/:queue/g' -e 's/\$2/:batch/g' -e 's/\$3/:lease/g' \
  -e 's/\$4/:kinds/g' -e 's/\$5/:worker/g' -e 's/ *$//')
case "$claim_sql" in
  "WITH picked AS"*"FOR UPDATE SKIP LOCKED"*"RETURNING"*) ;;
  *) fail "could not read the claim statement out of $lib" \
    "the shape of fn claim changed: update the awk program in scripts/bench-claim.sh" ;;
esac
case "$claim_sql" in
  *'$'* | *'{'*) fail "the claim statement has a parameter or placeholder this script does not know: $claim_sql" \
    "map it to a pgbench variable in scripts/bench-claim.sh" ;;
esac

# --- The container -------------------------------------------------------

out=target/bench-claim/$(date +%Y%m%d-%H%M%S)
mkdir -p "$out"
echo "$claim_sql;" >"$out/claim.sql"

run="brocanth-bench-claim-$(date +%s)-$$"
started=0
cleanup() {
  local code=$?
  if [ "$started" = 1 ]; then
    if [ "${BENCH_KEEP:-}" = 1 ]; then
      say "keeps the container $run; remove it with: docker rm -f -v $run"
    else
      docker rm -f -v "$run" >/dev/null 2>&1 || true
    fi
  fi
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

# The data is on the container's disk, not on a tmpfs as in
# scripts/database.sh: a claim commits, and the commit's fsync is part of
# its latency. shared_buffers holds the largest seed. The port is only so
# a person can look in during a run (psql on it); pgbench runs inside.
port=""
for _ in 1 2 3 4 5; do
  port=$(free_port)
  if docker run -d --name "$run" --label "brocanth.bench-claim=$run" \
    -p "127.0.0.1:$port:5432" \
    -e POSTGRES_USER=bench -e POSTGRES_PASSWORD=bench -e POSTGRES_DB=bench \
    "$pg_image" -c shared_buffers=512MB -c max_wal_size=4GB >/dev/null 2>"$out/docker.err"; then
    started=1
    rm -f "$out/docker.err"
    break
  fi
  docker rm -f -v "$run" >/dev/null 2>&1 || true
done
[ "$started" = 1 ] || { cat "$out/docker.err" >&2; fail "Postgres did not start" "read the Docker error above"; }
say "Postgres 16 in $run on 127.0.0.1:$port (user bench, password bench)"

psql() { docker exec -i -e PGPASSWORD=bench -e PGOPTIONS="-c client_min_messages=warning" "$run" psql -h 127.0.0.1 -U bench -d bench -v ON_ERROR_STOP=1 -qAtX "$@"; }

ready=0
for _ in $(seq 1 120); do
  if docker exec "$run" pg_isready -h 127.0.0.1 -U bench -d bench >/dev/null 2>&1; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { docker logs "$run" 2>&1 | tail -20 >&2; fail "Postgres is not ready after 120 s" "read its log above"; }

psql <crates/brocanth-queue-postgres/src/schema.sql >/dev/null
docker exec -i "$run" sh -c 'mkdir -p /tmp/bench && cat >/tmp/bench/claim.sql' <"$out/claim.sql"
pg_version=$(psql -c 'SHOW server_version')
say "schema applied; server $pg_version; the claim statement is in $out/claim.sql"

# --- One cell ------------------------------------------------------------

# percentile <p> <file of sorted numbers>: the nearest-rank percentile.
percentile() {
  awk -v p="$1" '{ v[NR] = $1 } END { if (NR == 0) { print "nan"; exit }
    i = int(p * NR + 0.999999); if (i < 1) i = 1; if (i > NR) i = NR; print v[i] }' "$2"
}

csv=$out/results.csv
echo "batch,claimers,claims,rows,rows_per_s,p50_ms,p99_ms,wal_bytes_per_row,fpi_per_row,seconds" >"$csv"

cell() {
  local batch=$1 clients=$2 per_client seed jobs t0 lsn0 lsn1 wal fpi claimed claims tps
  # Claims per claimer: enough for BENCH_ROWS rows, within the bounds.
  per_client=$(( (target_rows + clients * batch - 1) / (clients * batch) ))
  [ "$per_client" -ge "$min_claims" ] || per_client=$min_claims
  [ "$per_client" -le "$max_claims" ] || per_client=$max_claims
  jobs=$(( per_client * clients * batch ))
  # The seed covers every claim with a full batch, plus the backlog. So
  # no claim comes back short, and rows = claims x batch.
  seed=$(( jobs + backlog ))
  t0=$(date +%s)

  # A fresh table each cell: no dead rows from the cell before. The rows
  # are due in the past, one millisecond apart, in one queue and one kind,
  # with a 256-byte payload.
  psql >/dev/null <<SQL
TRUNCATE queue_bulk RESTART IDENTITY;
INSERT INTO queue_bulk (kind, queue, payload, available_at, max_attempts)
SELECT 'bench', 'bench', convert_to(repeat('x', 256), 'UTF8'),
       now() - interval '1 day' + g * interval '1 millisecond', 25
  FROM generate_series(1, $seed) AS g;
VACUUM (ANALYZE) queue_bulk;
CHECKPOINT;
SELECT pg_stat_reset_shared('wal');
SQL
  lsn0=$(psql -c 'SELECT pg_current_wal_lsn()')

  # -M prepared: each claimer prepares the statement once, as sqlx does.
  # The lease is 600 s, so no row comes back inside a cell. kinds is a
  # list, as the Worker sends (`filter_by_kind`).
  docker exec -e PGPASSWORD=bench "$run" sh -c 'rm -f /tmp/bench/log.*'
  docker exec -e PGPASSWORD=bench "$run" pgbench -h 127.0.0.1 -U bench -n \
    -M prepared -c "$clients" -j "$(( clients < 4 ? clients : 4 ))" -t "$per_client" \
    -D queue=bench -D batch="$batch" -D lease=600 -D 'kinds={bench}' -D worker=bench-claimer \
    -f /tmp/bench/claim.sql --log --log-prefix=/tmp/bench/log bench >"$out/pgbench-$batch-$clients.txt" 2>&1 \
    || { cat "$out/pgbench-$batch-$clients.txt" >&2; fail "pgbench failed at batch $batch, $clients claimers" "read its output above"; }

  lsn1=$(psql -c 'SELECT pg_current_wal_lsn()')
  wal=$(psql -c "SELECT pg_wal_lsn_diff('$lsn1', '$lsn0')::bigint")
  fpi=$(psql -c 'SELECT wal_fpi FROM pg_stat_wal')
  claimed=$(psql -c 'SELECT coalesce(sum(attempts), 0) FROM queue_bulk')
  claims=$(sed -n 's/^number of transactions actually processed: \([0-9]*\).*/\1/p' "$out/pgbench-$batch-$clients.txt")
  tps=$(sed -n 's/^tps = \([0-9.]*\).*/\1/p' "$out/pgbench-$batch-$clients.txt")
  [ "$claimed" = "$jobs" ] || say "warning: batch $batch, $clients claimers claimed $claimed rows, expected $jobs"

  # The per-claim latency is the third column of pgbench's log, in us.
  docker exec "$run" sh -c 'cat /tmp/bench/log.*' | awk '{ print $3 / 1000 }' | sort -g >"$out/lat.tmp"
  local p50 p99
  p50=$(percentile 0.50 "$out/lat.tmp")
  p99=$(percentile 0.99 "$out/lat.tmp")
  rm -f "$out/lat.tmp"

  awk -v b="$batch" -v c="$clients" -v n="$claims" -v r="$claimed" -v tps="$tps" \
    -v p50="$p50" -v p99="$p99" -v w="$wal" -v f="$fpi" -v s="$(( $(date +%s) - t0 ))" \
    'BEGIN { printf "%d,%d,%d,%d,%.0f,%.3f,%.3f,%.1f,%.4f,%d\n",
      b, c, n, r, (n > 0 ? tps * r / n : 0), p50, p99, (r > 0 ? w / r : 0), (r > 0 ? f / r : 0), s }' >>"$csv"
  say "$(tail -1 "$csv")"
}

say "matrix: batch {$batches} x claimers {$claimers}; results in $out"
for batch in $batches; do
  for clients in $claimers; do
    cell "$batch" "$clients"
  done
done

# --- The markdown table ---------------------------------------------------

{
  echo "# Claim benchmark, $(date -u +%Y-%m-%dT%H:%MZ)"
  echo
  echo "Postgres $pg_version ($pg_image), commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)$([ "$quick" = 1 ] && echo ', --quick: a smoke check, not a result')."
  echo "Load before the run: $load. The statement is in claim.sql."
  echo
  echo "| batch | claimers | claims | rows | rows/s | p50 ms | p99 ms | WAL B/row | FPI/row |"
  echo "|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
  tail -n +2 "$csv" | awk -F, '{ printf "| %s | %s | %s | %s | %s | %s | %s | %s | %s |\n", $1, $2, $3, $4, $5, $6, $7, $8, $9 }'
} >"$out/results.md"

cat "$out/results.md"
say "wrote $out/results.csv and $out/results.md"
