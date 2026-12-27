#!/usr/bin/env bash
# `mise run linux [option ...] [nextest argument ...]`: the workspace tests
# on Linux, in a container, from a Mac. CI runs on Linux; some behaviour
# differs from macOS (`sh` is dash and forks a child where macOS execs,
# /proc, signals, file system rules), and only a Linux run shows it.
#
# 1. It builds the image of scripts/linux.Dockerfile when the image is
#    missing: the toolchain of mise.toml and the cargo-nextest it pins.
#    The tag is a hash of that file.
# 2. It runs `cargo nextest run --locked` in a container, as a user that
#    is not root. The arguments go to nextest. Without `-p`, `--package`
#    or `--workspace` it adds `--workspace`. NEXTEST_PROFILE passes
#    through, and so does BROCANTH_EMBEDDED_TEST: the embedded Postgres
#    tests then download their archives in the container, each checked
#    against its pin (`mise run linux --features embedded -p brocanth-db`). The build jobs fit the Docker VM's memory: one job per
#    3 GiB (2 on colima's 8 GiB), and no more than CARGO_BUILD_JOBS.
#    Four jobs linking the big test binaries in 8 GiB ran the VM out of
#    memory: the run went silent for hours. A container the kernel
#    stopped for memory fails with a message that says so.
# 3. The worktree is mounted read-only at its own path (and ../zod beside
#    it, and the git directory), so paths and git answers match the host.
#    The Linux target directory is a named volume per worktree
#    (`brocanth-linux-target-<hash of the worktree path>`), mounted over
#    the worktree's `target/`: nextest and the tests find it where cargo
#    puts it on the host. It stays warm between runs. The cargo registry is one shared volume
#    (`brocanth-linux-cargo`).
# 4. The container has a name unique to the run and the label
#    `brocanth.linux`. A trap removes it on exit, after a failure and on
#    Ctrl-C. The exit code is the test result.
#
# Options (before the nextest arguments):
#   --doc       also run the doctests (`cargo test --doc`) after nextest
#   --database  reach the services a kept `mise run database` run left
#               (`scripts/database.sh --up`): the container joins the
#               Docker host network and reads target/database/services.env
#   --clean     remove this worktree's target volume and containers, then
#               stop (an agent runs it at teardown, beside `rm -rf target`)
#
# Examples:
#   mise run linux
#   mise run linux -p brocanth-db-backup --test base
#   mise run linux --database --all-features -p brocanth-storage
#
# It needs Docker (or colima).
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd -P)

say() { echo "linux: $*" >&2; }
fail() {
  say "$1"
  [ -n "${2:-}" ] && echo "help: $2" >&2
  exit 1
}

sha() { shasum -a 256 2>/dev/null || sha256sum; }
id=$(printf '%s' "$root" | sha | cut -c1-12)
target_volume="brocanth-linux-target-$id"
cargo_volume=brocanth-linux-cargo

doc=0
database=0
clean=0
args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --doc) doc=1 ;;
    --database) database=1 ;;
    --clean) clean=1 ;;
    --) shift; args+=("$@"); break ;;
    *) args+=("$1") ;;
  esac
  shift
done

command -v docker >/dev/null || fail "docker is not on PATH" "install Docker (or colima) and start it"
docker info >/dev/null 2>&1 || fail "Docker does not answer" "start Docker (or colima), then run again"

if [ "$clean" = 1 ]; then
  # The containers first: a volume in use cannot be removed.
  ids=$(docker ps -aq --filter "label=brocanth.linux=$root")
  # shellcheck disable=SC2086 # one id per word
  [ -z "$ids" ] || { docker rm -f -v $ids >/dev/null && say "removed $(echo $ids | wc -w | tr -d ' ') container(s)"; }
  if docker volume inspect "$target_volume" >/dev/null 2>&1; then
    docker volume rm "$target_volume" >/dev/null
    say "removed $target_volume"
  else
    say "no volume $target_volume"
  fi
  exit 0
fi

# The image, built once per version of the Dockerfile.
dockerfile=scripts/linux.Dockerfile
image="brocanth-linux:$(sha <"$dockerfile" | cut -c1-12)"
if ! docker image inspect "$image" >/dev/null 2>&1; then
  say "builds $image"
  docker build -t "$image" --label brocanth.linux=image - <"$dockerfile" >&2 \
    || fail "the image did not build" "read the Docker output above"
fi

# The mounts. The worktree and zod at their own paths, read-only: zod is
# the workspace dependency on ../zod (often a link; the container needs
# the real directory there). The git directory, so the CLI's build script
# finds the commit as on the host (a worktree's .git file points to it).
[ -d ../zod ] || fail "no ../zod beside $root" "check out zod beside brocanth (CI pins it with ZOD_REV)"
zod=$(cd ../zod && pwd -P)
mounts=(
  -v "$root:$root:ro"
  -v "$zod:$(dirname "$root")/zod:ro"
  -v "$target_volume:$root/target"
  -v "$cargo_volume:/home/builder/.cargo"
)
# The target volume covers `target/`: Docker needs the directory to mount
# on (the worktree is read-only in the container). A new volume belongs to
# root; the tests run as `builder`, so it gets that owner once.
mkdir -p target
if ! docker volume inspect "$target_volume" >/dev/null 2>&1; then
  docker volume create --label "brocanth.linux=$root" "$target_volume" >/dev/null
  docker run --rm --user root -v "$target_volume:/target" "$image" \
    chown builder:builder /target
fi
common=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)
case "$common" in
  "" | "$root"/*) ;;
  *) mounts+=(-v "$common:$common:ro") ;;
esac

# One build job per 3 GiB of the VM's memory, at least one, and no more
# than CARGO_BUILD_JOBS (BROCANTH_LINUX_JOBS overrides both).
mem=$(docker info --format '{{.MemTotal}}' 2>/dev/null || echo 0)
jobs=$(( mem / (3 * 1024 * 1024 * 1024) ))
[ "$jobs" -ge 1 ] || jobs=1
[ -n "${CARGO_BUILD_JOBS:-}" ] && [ "$CARGO_BUILD_JOBS" -lt "$jobs" ] && jobs=$CARGO_BUILD_JOBS
jobs=${BROCANTH_LINUX_JOBS:-$jobs}
envs=(-e CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}" -e RUST_BACKTRACE=1
  -e CARGO_BUILD_JOBS="$jobs")
[ -n "${NEXTEST_PROFILE:-}" ] && envs+=(-e "NEXTEST_PROFILE=$NEXTEST_PROFILE")
[ -n "${BROCANTH_EMBEDDED_TEST:-}" ] && envs+=(-e "BROCANTH_EMBEDDED_TEST=$BROCANTH_EMBEDDED_TEST")

network=()
if [ "$database" = 1 ]; then
  state=target/database/services.env
  [ -f "$state" ] || fail "no kept services ($state)" "start them with: scripts/database.sh --up"
  run=$(sed -n 's/^BROCANTH_DB_RUN=//p' "$state")
  up=$(docker ps -q --filter "label=brocanth.database=$run" --filter status=running | wc -l)
  [ "$up" -eq 6 ] || fail "the kept services ($run) are not all up" \
    "run scripts/database.sh --down, then scripts/database.sh --up"
  # The services listen on 127.0.0.1 of the Docker host (the colima VM):
  # on the host network the container reaches them at the same URLs.
  network=(--network host)
  while IFS= read -r line; do
    case "$line" in BROCANTH_DB_RUN=* | "") ;; *) envs+=(-e "$line") ;; esac
  done <"$state"
  envs+=(-e BROCANTH_QUEUE_REQUIRE_POSTGRES=1 -e BROCANTH_AUTH_REQUIRE_POSTGRES=1)
fi

nextest=(cargo nextest run --locked)
scope=0
for a in ${args[@]+"${args[@]}"}; do
  case "$a" in -p | -p* | --package | --package=* | --workspace) scope=1 ;; esac
done
[ "$scope" = 1 ] || nextest+=(--workspace)
nextest+=(${args[@]+"${args[@]}"})

# The doctests take the package and feature arguments, not nextest's.
doc_step=""
if [ "$doc" = 1 ]; then
  docargs=()
  next=0
  for a in ${args[@]+"${args[@]}"}; do
    if [ "$next" = 1 ]; then docargs+=("$a"); next=0; continue; fi
    case "$a" in
      -p | --package | -F | --features) docargs+=("$a"); next=1 ;;
      -p* | --package=* | --features=* | --all-features | --workspace) docargs+=("$a") ;;
    esac
  done
  [ "$scope" = 1 ] || docargs+=(--workspace)
  doc_step="cargo test --doc --locked --no-fail-fast $(printf '%q ' ${docargs[@]+"${docargs[@]}"})"
fi
# The run, then the size of the target volume for the summary. The exit
# code is the tests'.
script='code=0; "$@" || code=$?'
[ -n "$doc_step" ] && script="$script; [ \$code != 0 ] || $doc_step || code=\$?"
script="$script; echo \"linux: target volume $target_volume: \$(du -sh target | cut -f1)\" >&2; exit \$code"

name="brocanth-linux-$id-$(date +%s)-$$"
cleanup() {
  local code=$?
  if [ "$code" != 0 ] && [ "$(docker inspect -f '{{.State.OOMKilled}}' "$name" 2>/dev/null)" = true ]; then
    say "the container ran out of memory ($((mem / 1073741824)) GiB VM, $jobs build jobs)"
    echo "help: run again with fewer jobs (BROCANTH_LINUX_JOBS=1), or give the VM more memory (colima stop; colima start --memory <GiB>)" >&2
  elif [ "$code" = 137 ]; then
    say "the container was killed (137): most often the VM ran out of memory"
    echo "help: run again with BROCANTH_LINUX_JOBS=1, and read: colima ssh -- dmesg | tail" >&2
  fi
  docker rm -f -v "$name" >/dev/null 2>&1 || true
  [ -n "${started:-}" ] && say "$( [ "$code" = 0 ] && echo passed || echo "FAILED ($code)" ) in $(( $(date +%s) - started ))s"
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

tty=()
[ -t 0 ] && [ -t 1 ] && tty=(-t)
say "runs in $name ($jobs build jobs): ${nextest[*]}"
started=$(date +%s)
# Not `--rm`: the trap removes the container, also when docker itself is
# stopped. `--init` passes Ctrl-C on and reaps the tests' children.
docker run --name "$name" --label "brocanth.linux=$root" --init ${tty[@]+"${tty[@]}"} \
  "${mounts[@]}" "${envs[@]}" ${network[@]+"${network[@]}"} -w "$root" \
  "$image" bash -c "$script" bash "${nextest[@]}"
