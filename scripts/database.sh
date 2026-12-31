#!/usr/bin/env bash
# `mise run database`: the database gate. The CI `database` job runs this
# script too, so the laptop and CI start the same images, set the same
# variables and run the same commands.
#
# 1. It starts the services in containers: Postgres 16 (twice: one server
#    for `brocanth-queue-postgres` alone), Redis 7, MinIO, a GCS emulator
#    and Azurite. Each container has a name unique to the run and a free
#    port on 127.0.0.1, so two worktrees can run the gate at once.
# 2. It makes the S3 bucket and exports the variables the tests read
#    (CLAUDE.md "Tests").
# 3. It runs nextest, then the doctests, over DB_CRATES with every feature.
# 4. It removes the containers on exit, also after a failure or Ctrl-C.
#
# Usage:
#   scripts/database.sh [crate ...]   the crates given, or all of DB_CRATES
#   scripts/database.sh --down        remove the containers a kept run left
#   scripts/database.sh --up          start and keep the containers, run no test
#   scripts/database.sh --check       check DB_CRATES against the tests only
#
# BROCANTH_DB_KEEP=1 keeps the containers after the run and writes their
# variables to target/database/services.env. The next run with
# BROCANTH_DB_KEEP=1 uses them again; `--down` removes them. `--up` keeps
# them too, for `mise run linux --database` (scripts/linux.sh).
# BROCANTH_DB_STREAM_1GIB=1 also runs the stream memory rows at 1 GiB
# (docs/object-storage.md §13.8; CI does it nightly).
#
# It needs Docker, curl and python3 (to find a free port).
set -euo pipefail

cd "$(dirname "$0")/.."

# The images, by digest: Docker checks each image against it. The full
# version is in the comment. Bump the version and the digest together,
# from the registry's index digest.
# - pgsty/minio: a community build of MinIO; `minio/minio` images are no
#   longer published.
# - tustvold/fake-gcs-server: the fork the object_store project tests
#   against; upstream fake-gcs-server sends an XML-API PUT to its JSON
#   upload handler (checked on 1.52.2 and on 2026-08 latest).
# - mcr.microsoft.com/azure-storage/azurite: Microsoft's emulator, the blob
#   service only.
pg_image=postgres@sha256:8c56a5f8982cf54400049fdfa1887ac6c3894f9a3c2e1c96646a69a7b9751084 # 16.16
redis_image=redis@sha256:19f8c410eb398a34e767a57c9fd37cb9fb6e8c7b34439db8e8b856d861c10669 # 7.4.12
minio_image=pgsty/minio@sha256:b6bfe7239bfc83fb90d31612d9704d86039dd714f7904b3f1ad68f211e602372 # RELEASE.2026-08-04T00-00-00Z
gcs_image=tustvold/fake-gcs-server@sha256:dcd3aeacc07c731f1336e90c2889be2af8626ae993ee1fe2c0ba042ebbeb5a04
azurite_image=mcr.microsoft.com/azure-storage/azurite@sha256:c26024d62bf4a5b88a40968afd217234c00e1fc9a4790dc6105d1ca7979f6eec # 3.38.0

# Azurite's well-known account key: public, the same in every Azurite.
# Percent-encoded, for the URL.
azurite_key='Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq%2FK1SZFPTOtr%2FKBHBeksoGMGw%3D%3D'

# The crates whose tests read the variables below. `--check` (and each run
# of the full list) greps crates/*/src and crates/*/tests for the variable
# names and fails when a crate that names one is not here.
DB_CRATES=(
  brocanth-admin-model brocanth-analytics brocanth-attachments brocanth-audit
  brocanth-auth brocanth-backoffice brocanth-cache
  brocanth-cache-redis brocanth-db
  brocanth-db-backup
  brocanth-filters brocanth-flags brocanth-forms brocanth-jobs brocanth-mail
  brocanth-middleware
  brocanth-migrate brocanth-model brocanth-notifications
  brocanth-oauth-client brocanth-orgs
  brocanth-pagination brocanth-policy brocanth-policy-macros
  brocanth-queue-postgres brocanth-resource brocanth-rls
  brocanth-search brocanth-storage brocanth-table brocanth-webhooks
)
# A crate that names a variable but must not run here: brocanth-cli's only
# match is an ignored test that builds a generated project.
db_vars='BROCANTH_(TEST_DATABASE_URL|QUEUE_TEST_DATABASE_URL|CACHE_TEST_REDIS|STORAGE_TEST_(S3|GCS|AZURE)|MODEL_TEST_POSTGRES|JOBS_TEST_POSTGRES|CACHE_TEST_POSTGRES)'
db_exempt=(brocanth-cli)

state_dir=target/database
state="$state_dir/services.env"

say() { echo "database: $*" >&2; }
fail() {
  say "$1"
  [ -n "${2:-}" ] && echo "help: $2" >&2
  exit 1
}

check_crates() {
  local found missing="" known
  known=" ${DB_CRATES[*]} ${db_exempt[*]} "
  found=$(grep -rlE "$db_vars" crates/*/src crates/*/tests 2>/dev/null | cut -d/ -f2 | sort -u)
  for c in $found; do
    case "$known" in *" $c "*) ;; *) missing="$missing $c" ;; esac
  done
  for c in "${DB_CRATES[@]}"; do
    [ -d "crates/$c" ] || fail "DB_CRATES names $c, which is not under crates/" \
      "remove it from DB_CRATES in scripts/database.sh"
  done
  [ -z "$missing" ] || fail "these crates read a database variable but are not in DB_CRATES:$missing" \
    "add them to DB_CRATES in scripts/database.sh"
}

# `-v`: the images declare volumes (Postgres, Redis, MinIO); without it
# each run left one anonymous volume per service on the Docker disk.
remove_run() {
  local run=$1 ids
  ids=$(docker ps -aq --filter "label=brocanth.database=$run")
  # shellcheck disable=SC2086 # one id per word
  [ -z "$ids" ] || docker rm -f -v $ids >/dev/null
}

case "${1:-}" in
  --check)
    check_crates
    say "DB_CRATES names every crate that reads a database variable"
    exit 0
    ;;
  --down)
    if [ -f "$state" ]; then
      remove_run "$(sed -n 's/^BROCANTH_DB_RUN=//p' "$state")"
      rm -f "$state"
      say "removed the kept containers"
    else
      say "no kept containers (no $state)"
    fi
    exit 0
    ;;
  --up)
    export BROCANTH_DB_KEEP=1
    up_only=1
    shift
    ;;
  -*) fail "unknown option $1" "use [crate ...], --up, --down or --check" ;;
esac

if [ $# -gt 0 ]; then
  crates=("$@")
  for c in "${crates[@]}"; do
    [ -d "crates/$c" ] || fail "$c is not a crate under crates/" "name crates from DB_CRATES in scripts/database.sh"
  done
else
  crates=("${DB_CRATES[@]}")
  check_crates
fi
command -v docker >/dev/null || fail "docker is not on PATH" "install Docker (or colima) and start it"
docker info >/dev/null 2>&1 || fail "Docker does not answer" "start Docker (or colima), then run again"

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

# start <service> <inner port|same> <docker run options...> -- <image> <args...>
# Starts one container on a free host port and prints that port. With
# `same`, the container listens on the host port too, and `@PORT@` in the
# arguments becomes that port (the GCS emulator writes its own URL into
# its answers). A port that another process took in between gets a retry.
start() {
  local service=$1 inner=$2 port opts=() args=()
  shift 2
  while [ "$1" != "--" ]; do opts+=("$1"); shift; done
  shift
  for _ in 1 2 3 4 5; do
    port=$(free_port)
    args=("${@//@PORT@/$port}")
    if docker run -d --name "$run-$service" --label "brocanth.database=$run" \
      -p "127.0.0.1:$port:$([ "$inner" = same ] && echo "$port" || echo "$inner")" \
      ${opts[@]+"${opts[@]}"} "${args[@]}" >/dev/null 2>"$state_dir/$run-$service.err"; then
      rm -f "$state_dir/$run-$service.err"
      echo "$port"
      return 0
    fi
    docker rm -f -v "$run-$service" >/dev/null 2>&1 || true
  done
  cat "$state_dir/$run-$service.err" >&2
  fail "$service did not start" "read the Docker error above"
}

# wait_for <service> <command...>: runs the command until it succeeds.
wait_for() {
  local service=$1
  shift
  for _ in $(seq 1 120); do
    "$@" >/dev/null 2>&1 && return 0
    sleep 1
  done
  docker logs "$run-$service" 2>&1 | tail -20 >&2
  fail "$service is not ready after 120 s" "read its log above"
}

http_answers() { [ "$(curl -s -o /dev/null -w '%{http_code}' "$1")" != 000 ]; }

start_services() {
  run="brocanth-db-$(date +%s)-$$"
  # The data of Postgres and Redis in memory (tmpfs): faster, and no
  # volume to leave behind. MinIO keeps its volume: the 1 GiB stream rows
  # would fill the VM's memory.
  pg_port=$(start pg 5432 --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=brocanth \
    -e POSTGRES_PASSWORD=brocanth -e POSTGRES_DB=brocanth -- "$pg_image")
  queue_port=$(start queue 5432 --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=brocanth \
    -e POSTGRES_PASSWORD=brocanth -e POSTGRES_DB=queue -- "$pg_image")
  redis_port=$(start redis 6379 --tmpfs /data -- "$redis_image")
  minio_port=$(start minio 9000 -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
    -- "$minio_image" server /data)
  gcs_port=$(start gcs same -- "$gcs_image" \
    -scheme http -backend memory -port @PORT@ -public-host localhost:@PORT@)
  azurite_port=$(start azurite 10000 -- "$azurite_image" \
    azurite-blob --blobHost 0.0.0.0 --inMemoryPersistence)

  # Postgres answers on TCP only after its first-start scripts: the
  # server they run listens on the socket alone.
  wait_for pg docker exec "$run-pg" pg_isready -h 127.0.0.1 -U brocanth -d brocanth
  wait_for queue docker exec "$run-queue" pg_isready -h 127.0.0.1 -U brocanth -d queue
  wait_for redis docker exec "$run-redis" redis-cli ping
  wait_for minio curl -sf "http://127.0.0.1:$minio_port/minio/health/live"
  wait_for gcs curl -sf "http://127.0.0.1:$gcs_port/storage/v1/b"
  wait_for azurite http_answers "http://127.0.0.1:$azurite_port/"
  # The S3 suite needs its bucket; the GCS and Azure suites make their own.
  curl -sf --aws-sigv4 "aws:amz:us-east-1:s3" --user minioadmin:minioadmin \
    -X PUT "http://127.0.0.1:$minio_port/brocanth-test" >/dev/null \
    || fail "MinIO did not make the bucket brocanth-test" "run again; the log is: docker logs $run-minio"

  cat >"$state_dir/$run.env" <<EOF
BROCANTH_DB_RUN=$run
BROCANTH_TEST_DATABASE_URL=postgres://brocanth:brocanth@localhost:$pg_port/brocanth
BROCANTH_QUEUE_TEST_DATABASE_URL=postgres://brocanth:brocanth@localhost:$queue_port/queue
BROCANTH_CACHE_TEST_REDIS=redis://localhost:$redis_port
BROCANTH_STORAGE_TEST_S3=http://minioadmin:minioadmin@localhost:$minio_port/brocanth-test
BROCANTH_STORAGE_TEST_GCS=http://localhost:$gcs_port/brocanth-test
BROCANTH_STORAGE_TEST_AZURE=http://devstoreaccount1:$azurite_key@localhost:$azurite_port/brocanth-test
EOF
}

# A kept run answers when each of its containers is up.
kept_run_is_up() {
  local run up
  run=$(sed -n 's/^BROCANTH_DB_RUN=//p' "$state")
  up=$(docker ps -q --filter "label=brocanth.database=$run" --filter status=running | wc -l)
  [ "$up" -eq 6 ]
}

mkdir -p "$state_dir"
run=""
cleanup() {
  local code=$?
  if [ -n "$run" ] && [ "${BROCANTH_DB_KEEP:-}" != 1 ]; then
    remove_run "$run"
    rm -f "$state_dir/$run.env" "$state_dir/$run"-*.err
  fi
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [ "${BROCANTH_DB_KEEP:-}" = 1 ] && [ -f "$state" ] && kept_run_is_up; then
  say "uses the kept containers in $state"
  env_file=$state
else
  if [ -f "$state" ]; then
    remove_run "$(sed -n 's/^BROCANTH_DB_RUN=//p' "$state")"
    rm -f "$state"
  fi
  start_services
  env_file="$state_dir/$run.env"
  if [ "${BROCANTH_DB_KEEP:-}" = 1 ]; then
    mv "$env_file" "$state"
    env_file=$state
    say "keeps the containers ($run); remove them with: scripts/database.sh --down"
  fi
fi
if [ "${up_only:-}" = 1 ]; then
  say "the services are up ($env_file)"
  exit 0
fi

# Only the variables of this run: a per-crate override in the shell would
# point a crate at another database.
unset BROCANTH_MODEL_TEST_POSTGRES BROCANTH_JOBS_TEST_POSTGRES BROCANTH_CACHE_TEST_POSTGRES
set -a
# shellcheck disable=SC1090
. "$env_file"
set +a
# A missing database fails the run instead of skipping the tests.
export BROCANTH_QUEUE_REQUIRE_POSTGRES=1
export BROCANTH_AUTH_REQUIRE_POSTGRES=1

packages=()
for c in "${crates[@]}"; do packages+=(-p "$c"); done

# Every feature: the `postgres` tests of cache and storage sit behind one,
# and the S3, GCS and Azure runs of storage behind `s3`, `gcs` and
# `azure`. nextest runs the tests in parallel; the groups in
# .config/nextest.toml serialise the queue tests. The embedded Postgres
# tests skip without BROCANTH_EMBEDDED_TEST (`mise run embedded`).
say "nextest over: ${crates[*]}"
cargo nextest run --all-features --locked --profile ci "${packages[@]}"
say "doctests"
cargo test --doc --all-features --locked --no-fail-fast "${packages[@]}"
if [ "${BROCANTH_DB_STREAM_1GIB:-}" = 1 ]; then
  say "stream memory at 1 GiB"
  BROCANTH_STREAM_MEMORY_MIB=1024 cargo nextest run --all-features --locked --profile ci \
    -p brocanth-storage --test stream_memory --test upload_memory
fi
say "passed"
