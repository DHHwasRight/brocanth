#!/usr/bin/env bash
# `mise run standalone`: the standalone backoffice binary, live
# (docs/backoffice.md §8.9.9). Opt-in, on the laptop: run it before a merge
# that touches the binary or the image. It is not in the everyday gates.
#
# 1. The live run. It generates the `backoffice-standalone` shape into
#    target/generated/standalone, builds both binaries, starts Postgres in a
#    container, and starts the application with the wire on its own
#    listener and the backoffice with no database variable in its
#    environment. It checks the probes, the 403 page and its sign-in link, a
#    sign-in on the application, the admin and its tabs through the
#    backoffice, "Log out" through both, `--settings`, a refused `[db]`
#    flag, and readiness across a restart of the application. A second
#    backoffice with `app_url` checks the way back after a sign-in: the
#    application sends the browser to the page on that backoffice, at its
#    `office_url`, and refuses another origin.
# 2. The image. A project generated for a build names this checkout by
#    absolute path, outside the Docker build context, so the test copies
#    `git archive HEAD` into the project as `vendor/brocanth` and points
#    the manifest there, as the Dockerfile's header says. It builds the
#    image from the generated Dockerfile, runs both binaries from it
#    beside Postgres, and checks them with curl. `BROCANTH_STANDALONE_IMAGE=0`
#    skips it.
#
# Everything it starts is removed at the end: containers, the network, the
# image it built. The base images the build pulls stay in Docker's cache.
#
# The build target is `BROCANTH_BUILD_TARGET`, or target/generated.
set -euo pipefail

root=$PWD
work="$root/target/generated/standalone"
target="${BROCANTH_BUILD_TARGET:-$root/target/generated}"
project="$work/my-blog"
# Postgres 16, by digest: Docker checks the image against it. Bump the tag
# and the digest together, from the registry's index digest.
pg_image="postgres:16@sha256:dd2bf3ce2dc83a81674cf7f217fcfd8a5009a4b325dda5b843bfee82a06cff6f"
id="brocanth-standalone-$$"
picks="config,commands,db,model,auth,auth-screens,rsx,input,middleware,middleware-csrf,mail,flash,superuser,roles,admin,admin-model,policy,rls,flags,openapi,observability,observability-health,docker,docker-kubernetes,backoffice,backoffice-standalone"
pg_port=55440
app_port=43110
office_port=43111
wire_port=43112
return_port=43113
image_app_port=43120
image_office_port=43121
email="ops@example.com"
password="a long passphrase for the standalone run"
session_key="AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
totp_key="HxweHRwbGhkYFxYVFBMSERAPDg0MCwoJCAcGBQQDAgE"

pids=()
cleanup() {
  for pid in "${pids[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  done
  docker rm -f -v "$id-pg" "$id-image-pg" "$id-app" "$id-office" >/dev/null 2>&1 || true
  docker network rm "$id-net" >/dev/null 2>&1 || true
  docker rmi -f "$id:test" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "standalone: $*" >&2
  for container in "$id-app" "$id-office"; do
    docker logs "$container" >"$work/$container.log" 2>&1 || rm -f "$work/$container.log"
  done
  for log in "$work"/*.log; do
    [ -f "$log" ] || continue
    echo "----- $log" >&2
    tail -20 "$log" >&2
  done
  exit 1
}

for port in $pg_port $app_port $office_port $wire_port $return_port $image_app_port $image_office_port; do
  if lsof -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1; then
    fail "port $port is taken; free it or change it in scripts/standalone.sh"
  fi
done

# The status of a GET, with optional extra curl arguments.
status() {
  local url=$1
  shift
  curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$@" "$url" || echo 000
}

# Waits until `url` answers `want`, for at most `secs` seconds.
wait_for() {
  local url=$1 want=$2 secs=$3
  local until=$((SECONDS + secs))
  while [ "$(status "$url")" != "$want" ]; do
    [ $SECONDS -lt "$until" ] || fail "$url did not answer $want within ${secs}s"
    sleep 0.5
  done
}

# Signs in on the application at `base` and prints the session cookie
# (`name=value`): the CSRF cookie and field from the form, then the form.
sign_in() {
  local base=$1 dir="$work/signin"
  rm -rf "$dir" && mkdir -p "$dir"
  curl -s -D "$dir/form.headers" -o "$dir/form.html" "$base/account/signin" \
    || fail "the sign-in page did not answer"
  local csrf field
  csrf=$(grep -i '^set-cookie: __Host-csrf_token=' "$dir/form.headers" | head -1 \
    | sed -e 's/^[^:]*: //' -e 's/;.*//' | tr -d '\r')
  field=$(sed -n 's/.*name="_csrf_token" value="\([^"]*\)".*/\1/p' "$dir/form.html" | head -1)
  [ -n "$csrf" ] && [ -n "$field" ] || fail "the sign-in page set no CSRF cookie or field"
  curl -s -D "$dir/post.headers" -o /dev/null -H "cookie: $csrf" \
    --data-urlencode "email=$email" --data-urlencode "password=$password" \
    --data-urlencode "_csrf_token=$field" "$base/account/signin" \
    || fail "the sign-in post did not answer"
  grep -i '^set-cookie: session=' "$dir/post.headers" | head -1 \
    | sed -e 's/^[^:]*: //' -e 's/;.*//' | tr -d '\r'
}

# The checks both runs make, against a backoffice at `office` and an
# application at `app`.
check_backoffice() {
  local office=$1 app=$2
  wait_for "$office/readyz" 200 90
  [ "$(status "$office/up")" = 200 ] || fail "/up is not 200"
  local page="$work/page.html"
  local got
  got=$(curl -s -o "$page" -w '%{http_code}' "$office/admin")
  [ "$got" = 403 ] || fail "/admin with no cookie answered $got, not 403"
  grep -q 'href="/account/signin?next=/admin"' "$page" \
    || fail "the 403 page has no sign-in link"
  # The superuser is made at the application's start, in the background.
  local cookie=""
  local until=$((SECONDS + 30))
  while [ -z "$cookie" ]; do
    cookie=$(sign_in "$app")
    [ -n "$cookie" ] || { [ $SECONDS -lt "$until" ] || fail "the sign-in set no session"; sleep 1; }
  done
  for path in /admin /admin/roles /admin/flags /admin/api; do
    got=$(curl -s -o "$page" -w '%{http_code}' -H "cookie: $cookie" "$office$path")
    [ "$got" = 200 ] || fail "$path with a session answered $got, not 200"
  done
  grep -q 'My Blog admin' "$page" || fail "the admin's title is not on its pages"
  log_out "$office" "$app" "$cookie"
}

# The way back after a sign-in (docs/backoffice.md §8.9.11, 17), against a
# backoffice at `office` with `app_url` set to `app`: its 403 page links to
# the application's sign-in page with the return path as `next`; after the
# sign-in the application sends the browser back to the page on `office`,
# its `office_url`, and it refuses an address on another origin.
check_return() {
  local office=$1 app=$2 dir="$work/return"
  rm -rf "$dir" && mkdir -p "$dir"
  wait_for "$office/readyz" 200 30
  curl -s -o "$dir/page.html" "$office/admin/roles?page=1" || fail "the backoffice did not answer"
  local link
  link=$(sed -n 's/.*href="\([^"]*\)".*/\1/p' "$dir/page.html" | head -1 | sed 's/&amp;/\&/g')
  case "$link" in
    "$app/account/signin?next=/admin/_return"*) ;;
    *) fail "the 403 page links to '$link', not to the sign-in page with the way back" ;;
  esac
  curl -s -D "$dir/form.headers" -o "$dir/form.html" "$link" || fail "the sign-in page did not answer"
  local csrf next field
  csrf=$(grep -i '^set-cookie: __Host-csrf_token=' "$dir/form.headers" | head -1 \
    | sed -e 's/^[^:]*: //' -e 's/;.*//' | tr -d '\r')
  next=$(grep -i '^set-cookie: auth_next=' "$dir/form.headers" | head -1 \
    | sed -e 's/^[^:]*: //' -e 's/;.*//' | tr -d '\r')
  field=$(sed -n 's/.*name="_csrf_token" value="\([^"]*\)".*/\1/p' "$dir/form.html" | head -1)
  [ -n "$next" ] || fail "the sign-in page kept no next from '$link'"
  curl -s -D "$dir/post.headers" -o /dev/null -H "cookie: $csrf; $next" \
    --data-urlencode "email=$email" --data-urlencode "password=$password" \
    --data-urlencode "_csrf_token=$field" "$app/account/signin" \
    || fail "the sign-in post did not answer"
  local landed
  landed=$(grep -i '^location:' "$dir/post.headers" | head -1 | sed 's/^[^:]*: //' | tr -d '\r')
  [ "$landed" = "/admin/_return?to=/admin/roles%3Fpage%3D1" ] \
    || fail "the sign-in landed on '$landed', not on the way back"
  local back
  back=$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' "$app$landed")
  [ "$back" = "303 $office/admin/roles?page=1" ] \
    || fail "the way back answered '$back', not 303 to the backoffice's page"
  [ "$(status "$app/admin/_return?to=https%3A%2F%2Fevil.example%2Fadmin")" = 400 ] \
    || fail "the way back took another origin"
}

# "Log out": the admin's button posts to the backoffice, which answers 307
# to the application's sign-out; the same form, posted there, ends the
# session, and the backoffice then answers 403 to it.
log_out() {
  local office=$1 app=$2 session=$3 dir="$work/logout"
  rm -rf "$dir" && mkdir -p "$dir"
  curl -s -D "$dir/admin.headers" -o "$dir/admin.html" -H "cookie: $session" "$office/admin" \
    || fail "the admin did not answer"
  grep -q 'action="/admin/_logout"' "$dir/admin.html" || fail "the admin has no Log out button"
  local csrf field
  csrf=$(grep -i '^set-cookie: __Host-csrf_token=' "$dir/admin.headers" | head -1 \
    | sed -e 's/^[^:]*: //' -e 's/;.*//' | tr -d '\r')
  field=$(sed -n 's/.*name="_csrf_token" value="\([^"]*\)".*/\1/p' "$dir/admin.html" | head -1)
  [ -n "$csrf" ] && [ -n "$field" ] || fail "the admin set no CSRF cookie or field"
  curl -s -D "$dir/out.headers" -o /dev/null -H "cookie: $session; $csrf" \
    --data-urlencode "_csrf_token=$field" "$office/admin/_logout" || fail "Log out did not answer"
  grep -qE '^HTTP/[0-9.]+ 307' "$dir/out.headers" || fail "Log out did not answer 307"
  grep -qi '^location: /account/signout' "$dir/out.headers" \
    || fail "Log out does not send the browser to the application's sign-out"
  curl -s -D "$dir/signout.headers" -o /dev/null -H "cookie: $session; $csrf" \
    --data-urlencode "_csrf_token=$field" "$app/account/signout" || fail "the sign-out did not answer"
  grep -qE '^HTTP/[0-9.]+ 303' "$dir/signout.headers" || fail "the application did not sign out"
  # The application's half of the wire keeps a session for staff_ttl_secs.
  local until=$((SECONDS + 15))
  while [ "$(status "$office/admin" -H "cookie: $session")" != 403 ]; do
    [ $SECONDS -lt "$until" ] || fail "the backoffice still serves a session that signed out"
    sleep 1
  done
}

echo "standalone: generating the shape"
cargo build -q -p brocanth-cli
rm -rf "$work"
mkdir -p "$work"
(cd "$work" && "$root/target/debug/brocanth" create my-blog --no-git --no-color \
  --with "$picks" --brocanth-path "$root/crates/brocanth" >"$work/create.log" 2>&1) \
  || fail "the shape did not generate"
# A workspace of its own: target/ is inside this checkout's workspace.
printf '\n[workspace]\n' >>"$project/Cargo.toml"

echo "standalone: building both binaries"
CARGO_TARGET_DIR="$target" cargo build --bins --manifest-path "$project/Cargo.toml"
bin="$target/debug"

echo "standalone: starting Postgres"
docker run -d --name "$id-pg" --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=standalone -e POSTGRES_PASSWORD=standalone \
  -e POSTGRES_DB=standalone -p "127.0.0.1:$pg_port:5432" "$pg_image" >/dev/null
until docker exec "$id-pg" pg_isready -U standalone >/dev/null 2>&1; do sleep 0.5; done
sleep 1
db_url="postgres://standalone:standalone@127.0.0.1:$pg_port/standalone"
(cd "$project" && MY_BLOG_DB__URL="$db_url" "$bin/my-blog" migrate up >"$work/migrate.log" 2>&1) \
  || fail "the migrations did not apply"

secret="$work/service_secret"
openssl rand -hex 32 >"$secret"
chmod 644 "$secret"

start_app() {
  (cd "$project" && exec env MY_BLOG_DB__URL="$db_url" MY_BLOG_SESSION_KEY="$session_key" \
    MY_BLOG_TOTP_KEY="$totp_key" MY_BLOG_SUPERUSER_PASSWORD="$password" \
    MY_BLOG_ADDR="127.0.0.1:$app_port" "$bin/my-blog" serve --superuser.email="$email" \
    --backoffice.wire=true --backoffice.embedded=false \
    --backoffice.wire_addr="127.0.0.1:$wire_port" \
    --backoffice.office_url="http://127.0.0.1:$return_port" \
    --backoffice.service_secret_file="$secret" >>"$work/app.log" 2>&1) &
  app_pid=$!
  pids+=("$app_pid")
}

# The backoffice runs from a directory with no config file, and with no
# variable but PATH and HOME: it holds no database URL.
office_args=(--backoffice.addr="127.0.0.1:$office_port"
  --backoffice.data_url="http://127.0.0.1:$wire_port"
  --backoffice.service_secret_file="$secret")
mkdir -p "$work/office"

echo "standalone: the live run"
(cd "$work/office" && exec env -i PATH="$PATH" HOME="$HOME" "$bin/backoffice" "${office_args[@]}" \
  >>"$work/office.log" 2>&1) &
pids+=("$!")
# Up at once, and not ready while the application is down.
wait_for "http://127.0.0.1:$office_port/up" 200 20
[ "$(status "http://127.0.0.1:$office_port/readyz")" = 503 ] || fail "/readyz is not 503 with no application"
start_app
check_backoffice "http://127.0.0.1:$office_port" "http://127.0.0.1:$app_port"
(cd "$work/office" && exec env -i PATH="$PATH" HOME="$HOME" "$bin/backoffice" \
  --backoffice.addr="127.0.0.1:$return_port" --backoffice.app_url="http://127.0.0.1:$app_port" \
  --backoffice.data_url="http://127.0.0.1:$wire_port" \
  --backoffice.service_secret_file="$secret" >>"$work/return.log" 2>&1) &
return_pid=$!
pids+=("$return_pid")
check_return "http://127.0.0.1:$return_port" "http://127.0.0.1:$app_port"
kill -TERM "$return_pid" 2>/dev/null || true
wait "$return_pid" 2>/dev/null || true

settings=$(cd "$work/office" && env -i PATH="$PATH" HOME="$HOME" "$bin/backoffice" "${office_args[@]}" --settings)
if grep -q 'db\.' <<<"$settings"; then
  fail "backoffice --settings prints a [db] key"
fi
if (cd "$work/office" && env -i PATH="$PATH" HOME="$HOME" "$bin/backoffice" "${office_args[@]}" \
  --db.max_connections=3 >"$work/refused.log" 2>&1); then
  fail "the backoffice took a [db] flag"
fi
grep -q 'help:' "$work/refused.log" || fail "the refused [db] flag has no help: line"

# Stopped, the application takes the backoffice's readiness with it, and
# gives it back when it starts again. The stop drains the wire's own
# listener too, and exits 0.
kill -TERM "$app_pid"
wait "$app_pid" 2>/dev/null || fail "the application did not exit 0 on SIGTERM; see $work/app.log"
wait_for "http://127.0.0.1:$office_port/readyz" 503 10
[ "$(status "http://127.0.0.1:$office_port/up")" = 200 ] || fail "/up is not 200 while the application is down"
start_app
wait_for "http://127.0.0.1:$office_port/readyz" 200 60
kill -TERM "$app_pid" "${pids[0]}" 2>/dev/null || true
wait 2>/dev/null || true
pids=()
docker rm -f -v "$id-pg" >/dev/null
echo "standalone: the live run passed"

if [ "${BROCANTH_STANDALONE_IMAGE:-1}" = 0 ]; then
  echo "standalone: the image test is skipped (BROCANTH_STANDALONE_IMAGE=0)"
  exit 0
fi

echo "standalone: the image"
context="$work/image"
rm -rf "$context"
mkdir -p "$context"
(cd "$project" && tar -cf "$work/project.tar" --exclude ./target .)
tar -xf "$work/project.tar" -C "$context"
mkdir -p "$context/vendor/brocanth"
git -C "$root" archive --format=tar -o "$work/vendor.tar" HEAD
tar -xf "$work/vendor.tar" -C "$context/vendor/brocanth"
# The workspace takes `zod` from a sibling checkout (`path = "../zod"`), so
# it goes beside the workspace, at vendor/zod, from its own HEAD.
parent=$(dirname "$root")
if [ -d "$parent/zod" ]; then
  mkdir -p "$context/vendor/zod"
  git -C "$parent/zod" archive --format=tar -o "$work/zod.tar" HEAD
  tar -xf "$work/zod.tar" -C "$context/vendor/zod"
  sed -i.bak "s|\"$parent/zod\"|\"vendor/zod\"|g" "$context/Cargo.toml"
fi
rm -f "$work/project.tar" "$work/vendor.tar" "$work/zod.tar"
# The checkout's crates from vendor/, and no `[workspace]` of the project's
# own: as a root it would take the vendored crates in as its members, and
# they inherit from their own workspace.
sed -i.bak -e "s|$root/crates/|vendor/brocanth/crates/|g" -e '/^\[workspace\]$/d' \
  "$context/Cargo.toml"
rm -f "$context/Cargo.toml.bak"
grep -q 'path = "/' "$context/Cargo.toml" && fail "the manifest still names a path outside the build context"
# The generated Dockerfile, unchanged: a project generated with
# --brocanth-path gets the form without cargo-chef, which builds every path
# dependency inside the context.
cmp -s "$project/Dockerfile" "$context/Dockerfile" || fail "the image's Dockerfile is not the generated one"
docker build -t "$id:test" "$context"

docker network create "$id-net" >/dev/null
docker run -d --name "$id-image-pg" --network "$id-net" --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=standalone \
  -e POSTGRES_PASSWORD=standalone -e POSTGRES_DB=standalone "$pg_image" >/dev/null
until docker exec "$id-image-pg" pg_isready -U standalone >/dev/null 2>&1; do sleep 0.5; done
sleep 1
image_db="postgres://standalone:standalone@$id-image-pg:5432/standalone"
docker run --rm --network "$id-net" -e MY_BLOG_DB__URL="$image_db" "$id:test" \
  /app/my-blog migrate up >"$work/image-migrate.log" 2>&1 || fail "the image's migrations did not apply"
# The application in the development environment of the image's config/:
# in production its mail refuses the `log` transport, and this test has no
# SMTP server. The backoffice keeps the image's production environment.
docker run -d --name "$id-app" --network "$id-net" -p "127.0.0.1:$image_app_port:3000" \
  -v "$secret:/run/secrets/backoffice:ro" -e MY_BLOG_ENV=development \
  -e MY_BLOG_DB__URL="$image_db" \
  -e MY_BLOG_SESSION_KEY="$session_key" -e MY_BLOG_TOTP_KEY="$totp_key" \
  -e MY_BLOG_SUPERUSER_PASSWORD="$password" "$id:test" \
  /app/my-blog serve --superuser.email="$email" --backoffice.wire=true \
  --backoffice.embedded=false --backoffice.wire_addr=0.0.0.0:3002 \
  --backoffice.service_secret_file=/run/secrets/backoffice >/dev/null
docker run -d --name "$id-office" --network "$id-net" -p "127.0.0.1:$image_office_port:3000" \
  -v "$secret:/run/secrets/backoffice:ro" "$id:test" /app/backoffice \
  --backoffice.data_url="http://$id-app:3002" \
  --backoffice.service_secret_file=/run/secrets/backoffice >/dev/null
check_backoffice "http://127.0.0.1:$image_office_port" "http://127.0.0.1:$image_app_port"
if docker exec "$id-office" /app/backoffice --settings | grep -q 'db\.'; then
  fail "the image's backoffice --settings prints a [db] key"
fi
echo "standalone: the image passed"
