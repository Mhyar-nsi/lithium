#!/usr/bin/env bash
# Lithium end-to-end acceptance runner.
#
# Deploys real fixture applications through the installed Lithium CLI, exercises
# real PostgreSQL, MongoDB, Redis, MariaDB, RabbitMQ, NATS and MinIO services,
# and runs HTTP checks. It only deletes resources whose application id starts
# with "lithium-acceptance-" and its own Docker Compose project.
#
# Run as root on a disposable Linux host with systemd, Docker and an installed
# Lithium release. See docs/testing/acceptance.md.

set -uo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO_ROOT=$(cd "$SCRIPT_DIR/../.." && pwd)
FIXTURES="$REPO_ROOT/tests/fixtures/integration"
L=${LITHIUM_BIN:-/usr/local/bin/lithium}

WITH_MATRIX=0
WITH_DOCKERFILE=0
WITH_ROLLBACK=0
WITH_RECOVERY=1
KEEP=0

usage() {
  cat <<'EOF'
Usage: sudo tests/acceptance/run-acceptance.sh [options]

Options:
  --include-matrix       Also deploy the six-service Compose matrix
                         (MariaDB, MongoDB, Redis, RabbitMQ, NATS, MinIO).
  --include-dockerfile   Also deploy the Go Dockerfile fixture on Docker.
  --include-rollback     Also test failed-deployment auto rollback and manual rollback.
  --no-recovery          Skip dependency outage and recovery checks.
  --keep                 Keep applications, containers and the work directory.
  -h, --help             Show this help.

Environment overrides:
  ACCEPTANCE_PORT_BASE              Base port for apps (default 4400)
  ACCEPTANCE_HOST_PG_PORT           Host loopback PostgreSQL port (default 15442)
  ACCEPTANCE_HOST_PG_DOCKER_PORT    Docker bridge PostgreSQL port (default 15444)
  ACCEPTANCE_HOST_MONGO_PORT        Host loopback MongoDB port (default 27028)
  ACCEPTANCE_GIT_PORT               Fixture Git HTTP port (default 19418)
  ACCEPTANCE_HOST_PG_GATEWAY        Docker bridge gateway (default 172.17.0.1)
  ACCEPTANCE_WORK_DIR               Work directory (default /tmp/lithium-acceptance-run-<base>)
  LITHIUM_BIN                       Lithium CLI path (default /usr/local/bin/lithium)
EOF
}

for arg in "$@"; do
  case "$arg" in
    --include-matrix|--matrix) WITH_MATRIX=1 ;;
    --include-dockerfile|--dockerfile) WITH_DOCKERFILE=1 ;;
    --include-rollback|--rollback) WITH_ROLLBACK=1 ;;
    --no-recovery) WITH_RECOVERY=0 ;;
    --keep) KEEP=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; usage >&2; exit 2 ;;
  esac
done

BASE_PORT=${ACCEPTANCE_PORT_BASE:-4400}
PORT_NODE=$BASE_PORT
PORT_GO=$((BASE_PORT + 1))
PORT_PY=$((BASE_PORT + 2))
PORT_DOCKER=$((BASE_PORT + 3))
PORT_MATRIX=$((BASE_PORT + 4))
PORT_ROLL=$((BASE_PORT + 5))

HOST_PG_PORT=${ACCEPTANCE_HOST_PG_PORT:-15442}
HOST_PG_DOCKER_PORT=${ACCEPTANCE_HOST_PG_DOCKER_PORT:-15444}
HOST_MONGO_PORT=${ACCEPTANCE_HOST_MONGO_PORT:-27028}
HOST_PG_GATEWAY=${ACCEPTANCE_HOST_PG_GATEWAY:-172.17.0.1}
GIT_PORT=${ACCEPTANCE_GIT_PORT:-19418}
HOST_PROJECT=lithium-acceptance-run-host
WORK_DIR=${ACCEPTANCE_WORK_DIR:-/tmp/lithium-acceptance-run-$BASE_PORT}

ID_NODE=lithium-acceptance-node
ID_GO=lithium-acceptance-go
ID_PY=lithium-acceptance-python
ID_STATIC=lithium-acceptance-site
ID_DOCKER=lithium-acceptance-docker
ID_MATRIX=lithium-acceptance-matrix
ID_ROLL=lithium-acceptance-rollback
RUNNER_IDS=("$ID_NODE" "$ID_GO" "$ID_PY" "$ID_STATIC" "$ID_DOCKER" "$ID_MATRIX" "$ID_ROLL")

PASS=0
FAIL=0
FAILED_CHECKS=()
GIT_PID=""
WORK_READY=0
LAST_DEPLOYMENT_ID=""
NODE_URL="http://127.0.0.1:$PORT_NODE"
GO_URL="http://127.0.0.1:$PORT_GO"
PY_URL="http://127.0.0.1:$PORT_PY"

pass() {
  printf 'PASS  %s\n' "$1"
  PASS=$((PASS + 1))
}

fail() {
  printf 'FAIL  %s\n' "$1"
  FAIL=$((FAIL + 1))
  FAILED_CHECKS+=("$1")
}

info() {
  printf 'INFO  %s\n' "$1"
}

summary() {
  echo
  echo "=== Acceptance summary ==="
  echo "PASS=$PASS FAIL=$FAIL"
  if [ "$FAIL" -gt 0 ]; then
    printf 'Failed checks:\n'
    printf '  - %s\n' "${FAILED_CHECKS[@]}"
    return 1
  fi
  return 0
}

abort_run() {
  fail "$1"
  summary || true
  exit 1
}

container_for_service() {
  docker compose -f "$FIXTURES/host-services/compose.yaml" -p "$HOST_PROJECT" ps -q "$1" 2>/dev/null | head -1
}

delete_app_if_exists() {
  local id=$1
  if "$L" app show "$id" >/dev/null 2>&1; then
    local attempt
    for attempt in 1 2 3; do
      if "$L" app delete "$id" --yes >/dev/null 2>&1; then
        return 0
      fi
      sleep 2
    done
  fi
  return 0
}

cleanup() {
  local rc=$?
  if [ "$KEEP" -eq 1 ]; then
    echo
    echo "Keeping acceptance resources (--keep)."
    echo "Application IDs: ${RUNNER_IDS[*]}"
    echo "Host project: $HOST_PROJECT"
    echo "Work directory: $WORK_DIR"
    echo "Cleanup commands:"
    echo "  for id in ${RUNNER_IDS[*]}; do $L app delete \"\$id\" --yes; done"
    echo "  docker compose -f $FIXTURES/host-services/compose.yaml -p $HOST_PROJECT down -v"
    echo "  rm -rf $WORK_DIR /var/lib/lithium/apps/lithium-acceptance-{node,go,python,site,docker,matrix,rollback}"
    return "$rc"
  fi
  if [ -n "${GIT_PID:-}" ]; then
    kill "$GIT_PID" >/dev/null 2>&1 || true
    wait "$GIT_PID" >/dev/null 2>&1 || true
  fi
  local id
  for id in "${RUNNER_IDS[@]}"; do
    delete_app_if_exists "$id"
  done
  if command -v docker >/dev/null 2>&1; then
    docker compose -f "$FIXTURES/host-services/compose.yaml" -p "$HOST_PROJECT" down -v >/dev/null 2>&1 || true
    for id in "$ID_NODE" "$ID_MATRIX"; do
      local volumes volume
      volumes=$(docker volume ls -q --filter "label=com.docker.compose.project=lithium-$id" 2>/dev/null || true)
      for volume in $volumes; do
        if [ -n "$volume" ]; then
          docker volume rm "$volume" >/dev/null 2>&1 || true
        fi
      done
    done
    local images image
    images=$(docker images --format '{{.Repository}}:{{.Tag}}' 2>/dev/null | grep -E '^lithium-lithium-acceptance-(node-(api|worker)|matrix-app|docker):' || true)
    for image in $images; do
      docker rmi "$image" >/dev/null 2>&1 || true
    done
  fi
  for id in "${RUNNER_IDS[@]}"; do
    rm -rf "/var/lib/lithium/apps/$id" 2>/dev/null || true
  done
  if [ "$WORK_READY" -eq 1 ]; then
    rm -rf "$WORK_DIR" 2>/dev/null || true
  fi
  return "$rc"
}
trap cleanup EXIT

for cmd in "$L" docker git curl python3 runuser systemctl ss; do
  command -v "$cmd" >/dev/null 2>&1 || abort_run "required command not found: $cmd"
done
if ! docker compose version >/dev/null 2>&1; then
  abort_run "docker compose plugin is not available"
fi
if [ "$(id -u)" -ne 0 ]; then
  abort_run "run this acceptance runner as root"
fi
if ! runuser -u lithium -- docker info >/dev/null 2>&1; then
  abort_run "the lithium service user cannot use Docker (add it to the docker group and restart lithiumd)"
fi

echo "=== Lithium acceptance run ==="
echo "Host: $(uname -srm)"
echo "Lithium: $("$L" --version 2>&1 | head -1)"
echo "Docker: $(docker --version 2>&1 | head -1)"
echo "Ports: node=$PORT_NODE go=$PORT_GO python=$PORT_PY docker=$PORT_DOCKER matrix=$PORT_MATRIX rollback=$PORT_ROLL"
echo

mkdir -p "$WORK_DIR/repos" "$WORK_DIR/src"
WORK_READY=1
umask 077
SECRETS_FILE="$WORK_DIR/secrets.env"
rand_secret() {
  python3 -c 'import secrets; print(secrets.token_hex(16))'
}
{
  echo "POSTGRES_PASSWORD=$(rand_secret)"
  echo "MYSQL_PASSWORD=$(rand_secret)"
  echo "MYSQL_ROOT_PASSWORD=$(rand_secret)"
  echo "RABBITMQ_PASSWORD=$(rand_secret)"
  echo "MINIO_PASSWORD=$(rand_secret)"
} > "$SECRETS_FILE"
chmod 600 "$SECRETS_FILE"
set -a
# shellcheck disable=SC1090
. "$SECRETS_FILE"
set +a
SECRETS_READY=1
export HOST_PG_PORT HOST_PG_DOCKER_PORT HOST_MONGO_PORT HOST_PG_GATEWAY

echo "=== Preflight ==="
"$L" doctor > "$WORK_DIR/doctor.txt" 2>&1
doctor_rc=$?
if [ "$doctor_rc" -eq 0 ]; then
  pass "lithium doctor"
else
  fail "lithium doctor (rc=$doctor_rc)"
  tail -8 "$WORK_DIR/doctor.txt" | sed 's/^/    /'
fi
if grep -qE '(^|[[:space:]])WARN([[:space:]]|$)' "$WORK_DIR/doctor.txt"; then
  info "lithium doctor reported warnings; see $WORK_DIR/doctor.txt"
fi

for id in "${RUNNER_IDS[@]}"; do
  delete_app_if_exists "$id"
done

listening_addresses=$(ss -ltnH 2>/dev/null | awk '{print $4}')
port_busy() {
  grep -qE "[:.]$1$" <<< "$listening_addresses"
}
check_ports=("$PORT_NODE" "$PORT_GO" "$PORT_PY" "$HOST_PG_PORT" "$HOST_PG_DOCKER_PORT" "$HOST_MONGO_PORT" "$GIT_PORT")
[ "$WITH_DOCKERFILE" -eq 1 ] && check_ports+=("$PORT_DOCKER")
[ "$WITH_MATRIX" -eq 1 ] && check_ports+=("$PORT_MATRIX")
[ "$WITH_ROLLBACK" -eq 1 ] && check_ports+=("$PORT_ROLL")
busy_ports=()
for port in "${check_ports[@]}"; do
  if port_busy "$port"; then
    busy_ports+=("$port")
  fi
done
if [ "${#busy_ports[@]}" -eq 0 ]; then
  pass "required ports are free"
else
  abort_run "ports already in use: ${busy_ports[*]} (stop other acceptance or test services or set ACCEPTANCE_PORT_BASE and host port variables)"
fi

for fixture in node-postgres-redis go-postgres python-mongodb static-site host-services; do
  [ -d "$FIXTURES/$fixture" ] || abort_run "missing fixture directory: $fixture"
done
if [ "$WITH_MATRIX" -eq 1 ]; then
  [ -d "$FIXTURES/service-matrix" ] || abort_run "missing fixture directory: service-matrix"
fi

echo
echo "=== Start host test services ==="
HOST_COMPOSE=(docker compose -f "$FIXTURES/host-services/compose.yaml" -p "$HOST_PROJECT")
if "${HOST_COMPOSE[@]}" up -d > "$WORK_DIR/host-services-up.log" 2>&1; then
  pass "host services started (PostgreSQL, MongoDB)"
else
  fail "host services failed to start"
  tail -8 "$WORK_DIR/host-services-up.log" | sed 's/^/    /'
fi

wait_healthy() {
  local service=$1 timeout=${2:-90} cid status
  local i
  for i in $(seq 1 "$timeout"); do
    cid=$(container_for_service "$service")
    if [ -n "$cid" ]; then
      status=$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$cid" 2>/dev/null || true)
      if [ "$status" = "healthy" ]; then
        return 0
      fi
    fi
    sleep 1
  done
  return 1
}
if wait_healthy postgres 90; then
  pass "PostgreSQL test service is healthy"
else
  abort_run "PostgreSQL test service did not become healthy"
fi
if wait_healthy mongo 90; then
  pass "MongoDB test service is healthy"
else
  abort_run "MongoDB test service did not become healthy"
fi

echo
echo "=== Prepare fixture repositories ==="
make_repo() {
  local name=$1 src=$2
  local work="$WORK_DIR/src/$name"
  rm -rf "$work" "$WORK_DIR/repos/$name.git"
  mkdir -p "$work"
  cp -a "$src/." "$work/"
  (
    cd "$work" || exit 1
    git init -q -b main
    git add -A
    git -c user.name="Lithium Acceptance" -c user.email="acceptance@localhost" commit -qm "Acceptance fixture $name"
  ) || return 1
  git clone -q --bare "$work" "$WORK_DIR/repos/$name.git" || return 1
  git -C "$WORK_DIR/repos/$name.git" symbolic-ref HEAD refs/heads/main
}
make_repo node-postgres-redis "$FIXTURES/node-postgres-redis" || abort_run "cannot create node-postgres-redis repository"
make_repo go-postgres "$FIXTURES/go-postgres" || abort_run "cannot create go-postgres repository"
make_repo python-mongodb "$FIXTURES/python-mongodb" || abort_run "cannot create python-mongodb repository"
make_repo static-site "$FIXTURES/static-site" || abort_run "cannot create static-site repository"
if [ "$WITH_MATRIX" -eq 1 ]; then
  make_repo service-matrix "$FIXTURES/service-matrix" || abort_run "cannot create service-matrix repository"
fi
if [ "$WITH_ROLLBACK" -eq 1 ]; then
  make_repo rollback-go "$FIXTURES/go-postgres" || abort_run "cannot create rollback-go repository"
fi
pass "fixture Git repositories created"

python3 "$SCRIPT_DIR/git-http-server.py" --root "$WORK_DIR/repos" --port "$GIT_PORT" > "$WORK_DIR/git-http.log" 2>&1 &
GIT_PID=$!
git_ready=0
for _ in $(seq 1 30); do
  if ! kill -0 "$GIT_PID" >/dev/null 2>&1; then
    break
  fi
  if git ls-remote "http://127.0.0.1:$GIT_PORT/node-postgres-redis.git" HEAD >/dev/null 2>&1; then
    git_ready=1
    break
  fi
  sleep 1
done
if [ "$git_ready" -eq 1 ]; then
  pass "fixture Git HTTP server is ready on 127.0.0.1:$GIT_PORT"
else
  tail -5 "$WORK_DIR/git-http.log" 2>/dev/null | sed 's/^/    /'
  abort_run "fixture Git HTTP server did not start"
fi

http_code() {
  local url=$1 timeout=${2:-10}
  curl -sS -m "$timeout" -o /dev/null -w '%{http_code}' "$url" 2>/dev/null || true
}

wait_http() {
  local url=$1 expected=${2:-200} timeout=${3:-60} i code
  for i in $(seq 1 "$timeout"); do
    code=$(http_code "$url" 8)
    if [ "$code" = "$expected" ]; then
      return 0
    fi
    sleep 1
  done
  return 1
}

json_check() {
  local desc=$1 url=$2 expr=$3 body out
  body=$(curl -sS -m 20 "$url" 2>&1) || { fail "$desc (request failed)"; return; }
  if out=$(printf '%s' "$body" | python3 -c "import sys,json; d=json.load(sys.stdin); assert ($expr), d" 2>&1); then
    pass "$desc"
  else
    fail "$desc ($out)"
  fi
}

check_contains() {
  local desc=$1 needle=$2 hay=$3
  case "$hay" in
    *"$needle"*) pass "$desc" ;;
    *) fail "$desc (missing '$needle')" ;;
  esac
}

set_env() {
  local id=$1 key=$2 value=$3 scope=$4 secret=$5
  local args=(env set "$id" "$key" "$value" --scope "$scope")
  if [ "$secret" = "secret" ]; then
    args+=(--secret)
  fi
  if ! "$L" app "${args[@]}" >/dev/null 2>&1; then
    fail "set environment variable $key for $id"
  fi
}

deploy_watch() {
  local id=$1 out="$WORK_DIR/deploy-$1.out" rc
  : > "$out"
  "$L" app deploy "$id" --watch > "$out" 2>&1
  rc=$?
  LAST_DEPLOYMENT_ID=$(grep -oE '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' "$out" | head -1 || true)
  if [ "$rc" -eq 0 ] && grep -qE 'deployment .*: successful' "$out"; then
    pass "$id: deployment successful"
    return 0
  fi
  fail "$id: deployment failed (rc=$rc)"
  tail -4 "$out" | sed 's/^/    /'
  return 1
}

check_logs_no_secret() {
  local id=$1 secret=$2 dep=${3:-} found=0 logs
  logs=$("$L" app logs "$id" --lines 200 2>&1 || true)
  if grep -Fq -- "$secret" <<< "$logs"; then
    found=1
  fi
  if [ -n "$dep" ] && [ -f "/var/lib/lithium/logs/deployments/$dep.log" ]; then
    if grep -Fq -- "$secret" "/var/lib/lithium/logs/deployments/$dep.log"; then
      found=1
    fi
  fi
  if [ "$found" -eq 0 ]; then
    pass "$id: no secret value in runtime or deployment logs"
  else
    fail "$id: secret value found in logs"
  fi
}

echo
echo "=== Node Compose application (PostgreSQL + Redis + BullMQ worker) ==="
if "$L" app create \
  --name "Lithium Acceptance Node" \
  --description "Compose fixture: Fastify API, BullMQ worker, PostgreSQL and Redis" \
  --repo "http://127.0.0.1:$GIT_PORT/node-postgres-redis.git" \
  --branch main \
  --strategy compose \
  --runtime docker \
  --port "$PORT_NODE" \
  --health-path /healthz \
  --startup-timeout 300 > "$WORK_DIR/create-$ID_NODE.out" 2>&1; then
  pass "$ID_NODE: application created"
else
  fail "$ID_NODE: application create failed"
  tail -4 "$WORK_DIR/create-$ID_NODE.out" | sed 's/^/    /'
fi
set_env "$ID_NODE" POSTGRES_PASSWORD "$POSTGRES_PASSWORD" runtime secret
set_env "$ID_NODE" APP_PORT "$PORT_NODE" runtime plain
if deploy_watch "$ID_NODE"; then
  NODE_DEP=$LAST_DEPLOYMENT_ID
  if wait_http "$NODE_URL/readyz" 200 60; then
    pass "$ID_NODE: /readyz is ready"
  else
    fail "$ID_NODE: /readyz did not become ready"
  fi
  json_check "$ID_NODE: PostgreSQL and Redis report ready" "$NODE_URL/readyz" \
    'd["status"]=="ready" and d["postgres"]["ok"] is True and d["redis"]["ok"] is True and d["postgres"]["server"].startswith("PostgreSQL")'
  node_record_code=$(curl -sS -m 10 -o "$WORK_DIR/node-record.json" -w '%{http_code}' \
    -X POST "$NODE_URL/records" -H 'Content-Type: application/json' -d '{"name":"runner-node"}' 2>/dev/null || true)
  if [ "$node_record_code" = "201" ]; then
    pass "$ID_NODE: POST /records returned 201"
  else
    fail "$ID_NODE: POST /records returned $node_record_code"
  fi
  node_job_code=$(curl -sS -m 10 -o "$WORK_DIR/node-job.json" -w '%{http_code}' \
    -X POST "$NODE_URL/jobs" -H 'Content-Type: application/json' -d '{"value":"runner job"}' 2>/dev/null || true)
  if [ "$node_job_code" = "202" ]; then
    pass "$ID_NODE: POST /jobs returned 202"
    job_id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$WORK_DIR/node-job.json" 2>/dev/null || true)
    job_done=0
    if [ -n "$job_id" ]; then
      for _ in $(seq 1 30); do
        if curl -sS -m 8 "$NODE_URL/jobs/$job_id" > "$WORK_DIR/node-job-status.json" 2>/dev/null; then
          if python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); raise SystemExit(0 if d.get("state")=="completed" and d.get("result")=="processed:RUNNER JOB" else 1)' "$WORK_DIR/node-job-status.json" 2>/dev/null; then
            job_done=1
            break
          fi
        fi
        sleep 1
      done
    fi
    if [ "$job_done" -eq 1 ]; then
      pass "$ID_NODE: BullMQ worker completed the job through Redis"
    else
      fail "$ID_NODE: BullMQ job did not complete with the expected result"
    fi
  else
    fail "$ID_NODE: POST /jobs returned $node_job_code"
  fi
  ports_output=$(docker ps --filter "label=com.docker.compose.project=lithium-$ID_NODE" --format '{{.Names}}|{{.Ports}}' 2>/dev/null || true)
  check_contains "$ID_NODE: API port is published" "0.0.0.0:$PORT_NODE->3000/tcp" "$ports_output"
  if grep -qE -- '->(5432|6379)/tcp' <<< "$ports_output"; then
    fail "$ID_NODE: internal PostgreSQL or Redis port is published"
  else
    pass "$ID_NODE: internal PostgreSQL and Redis ports are not published"
  fi
  check_logs_no_secret "$ID_NODE" "$POSTGRES_PASSWORD" "$NODE_DEP"
else
  NODE_DEP=""
fi

echo
echo "=== Go native application (systemd + PostgreSQL) ==="
if "$L" app create \
  --name "Lithium Acceptance Go" \
  --description "Native Go API using pgx against PostgreSQL" \
  --repo "http://127.0.0.1:$GIT_PORT/go-postgres.git" \
  --branch main \
  --strategy native \
  --runtime systemd \
  --build-command "go build -o app ." \
  --start-command "./app" \
  --port "$PORT_GO" \
  --health-path /healthz \
  --startup-timeout 60 > "$WORK_DIR/create-$ID_GO.out" 2>&1; then
  pass "$ID_GO: application created"
else
  fail "$ID_GO: application create failed"
  tail -4 "$WORK_DIR/create-$ID_GO.out" | sed 's/^/    /'
fi
set_env "$ID_GO" DATABASE_URL "postgres://app:${POSTGRES_PASSWORD}@127.0.0.1:${HOST_PG_PORT}/app?sslmode=disable" runtime secret
if deploy_watch "$ID_GO"; then
  if wait_http "$GO_URL/readyz" 200 30; then
    pass "$ID_GO: /readyz is ready"
  else
    fail "$ID_GO: /readyz did not become ready"
  fi
  json_check "$ID_GO: /readyz reports status ready" "$GO_URL/readyz" 'd["status"]=="ready"'
  db_info_body=$(curl -sS -m 10 "$GO_URL/db-info" 2>/dev/null || true)
  check_contains "$ID_GO: /db-info reports PostgreSQL" "PostgreSQL" "$db_info_body"
  go_record_code=$(curl -sS -m 10 -o /dev/null -w '%{http_code}' \
    -X POST "$GO_URL/records" -H 'Content-Type: application/json' -d '{"name":"runner-go"}' 2>/dev/null || true)
  if [ "$go_record_code" = "201" ]; then
    pass "$ID_GO: POST /records returned 201"
  else
    fail "$ID_GO: POST /records returned $go_record_code"
  fi
  go_records_body=$(curl -sS -m 10 "$GO_URL/records" 2>/dev/null || true)
  check_contains "$ID_GO: created record is listed" "runner-go" "$go_records_body"
  if systemctl is-active --quiet "lithium-app-$ID_GO"; then
    pass "$ID_GO: hardened systemd unit is active"
  else
    fail "$ID_GO: systemd unit is not active"
  fi
else
  GO_URL=""
fi

echo
echo "=== Python native application (systemd + MongoDB) ==="
if "$L" app create \
  --name "Lithium Acceptance Python" \
  --description "Native FastAPI application using MongoDB" \
  --repo "http://127.0.0.1:$GIT_PORT/python-mongodb.git" \
  --branch main \
  --strategy native \
  --runtime systemd \
  --build-command "python3 -m venv --copies .venv && .venv/bin/python -m pip install --no-cache-dir -r requirements.txt" \
  --start-command '.venv/bin/python -m uvicorn app:app --host 0.0.0.0 --port $PORT' \
  --port "$PORT_PY" \
  --health-path /healthz \
  --startup-timeout 180 > "$WORK_DIR/create-$ID_PY.out" 2>&1; then
  pass "$ID_PY: application created"
else
  fail "$ID_PY: application create failed"
  tail -4 "$WORK_DIR/create-$ID_PY.out" | sed 's/^/    /'
fi
set_env "$ID_PY" MONGODB_URL "mongodb://127.0.0.1:${HOST_MONGO_PORT}" runtime plain
set_env "$ID_PY" MONGODB_DB "lithium_acceptance_run" runtime plain
if deploy_watch "$ID_PY"; then
  if wait_http "$PY_URL/readyz" 200 30; then
    pass "$ID_PY: /readyz is ready"
  else
    fail "$ID_PY: /readyz did not become ready"
  fi
  json_check "$ID_PY: /readyz reports the MongoDB database" "$PY_URL/readyz" \
    'd["status"]=="ready" and d["database"]=="lithium_acceptance_run"'
  py_item_code=$(curl -sS -m 10 -o /dev/null -w '%{http_code}' \
    -X POST "$PY_URL/items" -H 'Content-Type: application/json' -d '{"name":"runner-python"}' 2>/dev/null || true)
  if [ "$py_item_code" = "201" ]; then
    pass "$ID_PY: POST /items returned 201"
  else
    fail "$ID_PY: POST /items returned $py_item_code"
  fi
  py_items_body=$(curl -sS -m 10 "$PY_URL/items" 2>/dev/null || true)
  check_contains "$ID_PY: created item is listed" "runner-python" "$py_items_body"
else
  PY_URL=""
fi

echo
echo "=== Native application isolation and secret masking ==="
go_user="lithium-$ID_GO"
if [ -d "/var/lib/lithium/apps/$ID_PY" ]; then
  if runuser -u "$go_user" -- sh -c "ls '/var/lib/lithium/apps/$ID_PY' >/dev/null 2>&1"; then
    fail "isolation: Go app user can list the Python application directory"
  else
    pass "isolation: Go app user cannot list another application directory"
  fi
fi
if runuser -u "$go_user" -- sh -c 'head -c 16 /var/lib/lithium/lithium.db >/dev/null 2>&1'; then
  fail "isolation: Go app user can read the control-plane database"
else
  pass "isolation: Go app user cannot read the control-plane database"
fi
if runuser -u "$go_user" -- sh -c 'ls /run/lithium >/dev/null 2>&1'; then
  fail "isolation: Go app user can access /run/lithium"
else
  pass "isolation: Go app user cannot access /run/lithium"
fi
if runuser -u "$go_user" -- sh -c "ls '/var/lib/lithium/apps/$ID_GO/releases' >/dev/null 2>&1"; then
  pass "isolation: Go app user can read its own release directory"
else
  fail "isolation: Go app user cannot read its own release directory"
fi
env_output=$("$L" app env list "$ID_GO" 2>&1 || true)
check_contains "secret masking: CLI hides the secret value" "(hidden)" "$env_output"
if grep -Fq -- "$POSTGRES_PASSWORD" <<< "$env_output"; then
  fail "secret masking: CLI output contains the secret value"
else
  pass "secret masking: CLI output does not contain the secret value"
fi
if runuser -u "$go_user" -- sh -c "cat '/var/lib/lithium/apps/$ID_GO/config/environment' >/dev/null 2>&1"; then
  fail "isolation: Go app user can read the environment file"
else
  pass "isolation: Go app user cannot read the environment file"
fi

echo
echo "=== Static site strategy ==="
if "$L" app create \
  --name "Lithium Acceptance Site" \
  --description "Static site acceptance fixture" \
  --repo "http://127.0.0.1:$GIT_PORT/static-site.git" \
  --branch main \
  --strategy static \
  --base-dir . \
  --output-dir . > "$WORK_DIR/create-$ID_STATIC.out" 2>&1; then
  pass "$ID_STATIC: application created"
else
  fail "$ID_STATIC: application create failed"
  tail -4 "$WORK_DIR/create-$ID_STATIC.out" | sed 's/^/    /'
fi
if deploy_watch "$ID_STATIC"; then
  static_current="/var/lib/lithium/apps/$ID_STATIC/current"
  if [ -f "$static_current/index.html" ] && grep -q '<title>Lithium Acceptance Static</title>' "$static_current/index.html"; then
    pass "$ID_STATIC: release contains the fixture index.html and current link"
  else
    fail "$ID_STATIC: release index.html is missing or has unexpected content"
  fi
fi
if "$L" app start "$ID_STATIC" >/dev/null 2>&1; then
  fail "$ID_STATIC: static application unexpectedly accepted a start action"
else
  pass "$ID_STATIC: static application rejects process start actions"
fi
info "static HTTP serving needs Caddy enabled and a domain; static release verification is artifact-only in this runner"

if [ "$WITH_DOCKERFILE" -eq 1 ]; then
  echo
  echo "=== Go Dockerfile application (Docker + host PostgreSQL) ==="
  if "$L" app create \
    --name "Lithium Acceptance Docker" \
    --description "Dockerfile fixture using PostgreSQL on the Docker bridge gateway" \
    --repo "http://127.0.0.1:$GIT_PORT/go-postgres.git" \
    --branch main \
    --strategy dockerfile \
    --runtime docker \
    --port "$PORT_DOCKER" \
    --health-path /healthz \
    --startup-timeout 180 > "$WORK_DIR/create-$ID_DOCKER.out" 2>&1; then
    pass "$ID_DOCKER: application created"
  else
    fail "$ID_DOCKER: application create failed"
    tail -4 "$WORK_DIR/create-$ID_DOCKER.out" | sed 's/^/    /'
  fi
  set_env "$ID_DOCKER" DATABASE_URL "postgres://app:${POSTGRES_PASSWORD}@${HOST_PG_GATEWAY}:${HOST_PG_DOCKER_PORT}/app?sslmode=disable" runtime secret
  if deploy_watch "$ID_DOCKER"; then
    DOCKER_DEP=$LAST_DEPLOYMENT_ID
    DOCKER_URL="http://127.0.0.1:$PORT_DOCKER"
    if wait_http "$DOCKER_URL/readyz" 200 30; then
      pass "$ID_DOCKER: /readyz is ready"
    else
      fail "$ID_DOCKER: /readyz did not become ready"
    fi
    docker_db_info=$(curl -sS -m 10 "$DOCKER_URL/db-info" 2>/dev/null || true)
    check_contains "$ID_DOCKER: /db-info reports PostgreSQL" "PostgreSQL" "$docker_db_info"
    docker_record_code=$(curl -sS -m 10 -o /dev/null -w '%{http_code}' \
      -X POST "$DOCKER_URL/records" -H 'Content-Type: application/json' -d '{"name":"runner-docker"}' 2>/dev/null || true)
    if [ "$docker_record_code" = "201" ]; then
      pass "$ID_DOCKER: POST /records returned 201"
    else
      fail "$ID_DOCKER: POST /records returned $docker_record_code"
    fi
    docker_ports=$(docker ps --filter "label=lithium.app=$ID_DOCKER" --format '{{.Names}}|{{.Ports}}' 2>/dev/null || true)
    check_contains "$ID_DOCKER: port is published on VM loopback only" "127.0.0.1:$PORT_DOCKER->$PORT_DOCKER/tcp" "$docker_ports"
    check_logs_no_secret "$ID_DOCKER" "$POSTGRES_PASSWORD" "$DOCKER_DEP"
  fi
fi

if [ "$WITH_MATRIX" -eq 1 ]; then
  echo
  echo "=== Multi-service Compose matrix (MariaDB, MongoDB, Redis, RabbitMQ, NATS, MinIO) ==="
  if "$L" app create \
    --name "Lithium Acceptance Matrix" \
    --description "Compose fixture: MariaDB, MongoDB, Redis, RabbitMQ, NATS and MinIO" \
    --repo "http://127.0.0.1:$GIT_PORT/service-matrix.git" \
    --branch main \
    --strategy compose \
    --runtime docker \
    --port "$PORT_MATRIX" \
    --health-path /healthz \
    --startup-timeout 300 > "$WORK_DIR/create-$ID_MATRIX.out" 2>&1; then
    pass "$ID_MATRIX: application created"
  else
    fail "$ID_MATRIX: application create failed"
    tail -4 "$WORK_DIR/create-$ID_MATRIX.out" | sed 's/^/    /'
  fi
  set_env "$ID_MATRIX" MYSQL_PASSWORD "$MYSQL_PASSWORD" runtime secret
  set_env "$ID_MATRIX" MYSQL_ROOT_PASSWORD "$MYSQL_ROOT_PASSWORD" runtime secret
  set_env "$ID_MATRIX" RABBITMQ_PASSWORD "$RABBITMQ_PASSWORD" runtime secret
  set_env "$ID_MATRIX" MINIO_PASSWORD "$MINIO_PASSWORD" runtime secret
  set_env "$ID_MATRIX" APP_PORT "$PORT_MATRIX" runtime plain
  if deploy_watch "$ID_MATRIX"; then
    MATRIX_DEP=$LAST_DEPLOYMENT_ID
    MATRIX_URL="http://127.0.0.1:$PORT_MATRIX"
    if wait_http "$MATRIX_URL/healthz" 200 30; then
      pass "$ID_MATRIX: /healthz is ready"
    else
      fail "$ID_MATRIX: /healthz did not become ready"
    fi
    matrix_ok=0
    for _ in $(seq 1 90); do
      if curl -sS -m 20 "$MATRIX_URL/matrix/check" > "$WORK_DIR/matrix-check.json" 2>/dev/null; then
        if python3 -c 'import json,sys
d=json.load(open(sys.argv[1]))
keys=("mysql","mongodb","redis","rabbitmq","nats","minio")
ok=d.get("ok") is True and all(d.get("checks",{}).get(k,{}).get("ok") is True for k in keys)
raise SystemExit(0 if ok else 1)' "$WORK_DIR/matrix-check.json" 2>/dev/null; then
          matrix_ok=1
          break
        fi
      fi
      sleep 2
    done
    if [ "$matrix_ok" -eq 1 ]; then
      pass "$ID_MATRIX: all six services passed functional checks"
    else
      fail "$ID_MATRIX: matrix checks did not all pass"
    fi
    matrix_ports=$(docker ps --filter "label=com.docker.compose.project=lithium-$ID_MATRIX" --format '{{.Names}}|{{.Ports}}' 2>/dev/null || true)
    check_contains "$ID_MATRIX: API port is published" "0.0.0.0:$PORT_MATRIX->3000/tcp" "$matrix_ports"
    if grep -qE -- '->(3306|27017|6379|5672|4222|9000)/tcp' <<< "$matrix_ports"; then
      fail "$ID_MATRIX: an internal service port is published"
    else
      pass "$ID_MATRIX: internal service ports are not published"
    fi
    check_logs_no_secret "$ID_MATRIX" "$MYSQL_PASSWORD" "$MATRIX_DEP"
    check_logs_no_secret "$ID_MATRIX" "$RABBITMQ_PASSWORD" "$MATRIX_DEP"
    check_logs_no_secret "$ID_MATRIX" "$MINIO_PASSWORD" "$MATRIX_DEP"
  fi
fi

if [ "$WITH_RECOVERY" -eq 1 ]; then
  echo
  echo "=== Dependency outage and recovery ==="
  "${HOST_COMPOSE[@]}" stop postgres >/dev/null 2>&1
  sleep 1
  go_outage_code=$(http_code "$GO_URL/readyz" 8)
  if [ "$go_outage_code" = "503" ]; then
    pass "recovery: Go /readyz returns 503 while PostgreSQL is stopped"
  else
    fail "recovery: Go /readyz returned $go_outage_code while PostgreSQL is stopped"
  fi
  go_health_code=$(http_code "$GO_URL/healthz" 8)
  if [ "$go_health_code" = "200" ]; then
    pass "recovery: Go /healthz stays 200 while PostgreSQL is stopped"
  else
    fail "recovery: Go /healthz returned $go_health_code while PostgreSQL is stopped"
  fi
  py_alive_code=$(http_code "$PY_URL/readyz" 8)
  if [ "$py_alive_code" = "200" ]; then
    pass "recovery: Python stays ready while PostgreSQL is stopped"
  else
    fail "recovery: Python /readyz returned $py_alive_code while PostgreSQL is stopped"
  fi
  "${HOST_COMPOSE[@]}" start postgres >/dev/null 2>&1
  if wait_healthy postgres 90 && wait_http "$GO_URL/readyz" 200 60; then
    pass "recovery: Go reconnects after PostgreSQL restarts"
  else
    fail "recovery: Go did not recover after PostgreSQL restarts"
  fi
  if wait_http "$NODE_URL/readyz" 200 60; then
    pass "recovery: Node API reconnects after PostgreSQL restarts"
  else
    fail "recovery: Node API did not recover after PostgreSQL restarts"
  fi
  go_records_after=$(curl -sS -m 10 "$GO_URL/records" 2>/dev/null || true)
  check_contains "recovery: Go records persisted across PostgreSQL restart" "runner-go" "$go_records_after"
  node_records_after=$(curl -sS -m 10 "$NODE_URL/records" 2>/dev/null || true)
  check_contains "recovery: Node records persisted across PostgreSQL restart" "runner-node" "$node_records_after"

  "${HOST_COMPOSE[@]}" stop mongo >/dev/null 2>&1
  sleep 1
  py_outage_code=$(http_code "$PY_URL/readyz" 8)
  if [ "$py_outage_code" = "503" ]; then
    pass "recovery: Python /readyz returns 503 while MongoDB is stopped"
  else
    fail "recovery: Python /readyz returned $py_outage_code while MongoDB is stopped"
  fi
  py_health_code=$(http_code "$PY_URL/healthz" 8)
  if [ "$py_health_code" = "200" ]; then
    pass "recovery: Python /healthz stays 200 while MongoDB is stopped"
  else
    fail "recovery: Python /healthz returned $py_health_code while MongoDB is stopped"
  fi
  go_alive_code=$(http_code "$GO_URL/readyz" 8)
  if [ "$go_alive_code" = "200" ]; then
    pass "recovery: Go stays ready while MongoDB is stopped"
  else
    fail "recovery: Go /readyz returned $go_alive_code while MongoDB is stopped"
  fi
  "${HOST_COMPOSE[@]}" start mongo >/dev/null 2>&1
  if wait_healthy mongo 90 && wait_http "$PY_URL/readyz" 200 60; then
    pass "recovery: Python reconnects after MongoDB restarts"
  else
    fail "recovery: Python did not recover after MongoDB restarts"
  fi
  py_items_after=$(curl -sS -m 10 "$PY_URL/items" 2>/dev/null || true)
  check_contains "recovery: Python items persisted across MongoDB restart" "runner-python" "$py_items_after"
fi

if [ "$WITH_ROLLBACK" -eq 1 ]; then
  echo
  echo "=== Failed deployment rollback and manual rollback ==="
  if "$L" app create \
    --name "Lithium Acceptance Rollback" \
    --description "Rollback acceptance fixture" \
    --repo "http://127.0.0.1:$GIT_PORT/rollback-go.git" \
    --branch main \
    --strategy native \
    --runtime systemd \
    --build-command "go build -o app ." \
    --start-command "./app" \
    --port "$PORT_ROLL" \
    --health-path /healthz \
    --startup-timeout 30 > "$WORK_DIR/create-$ID_ROLL.out" 2>&1; then
    pass "$ID_ROLL: application created"
  else
    fail "$ID_ROLL: application create failed"
    tail -4 "$WORK_DIR/create-$ID_ROLL.out" | sed 's/^/    /'
  fi
  set_env "$ID_ROLL" DATABASE_URL "postgres://app:${POSTGRES_PASSWORD}@127.0.0.1:${HOST_PG_PORT}/app?sslmode=disable" runtime secret
  if deploy_watch "$ID_ROLL"; then
    roll_dep1=$LAST_DEPLOYMENT_ID
    roll_ok=1
    git clone -q -b main "$WORK_DIR/repos/rollback-go.git" "$WORK_DIR/rollback-work" || roll_ok=0
    if [ "$roll_ok" -eq 1 ]; then
      printf '\n// intentional startup failure for acceptance rollback\nfunc init() { panic("acceptance rollback failure") }\n' >> "$WORK_DIR/rollback-work/main.go"
      (
        cd "$WORK_DIR/rollback-work" || exit 1
        git add main.go
        git -c user.name="Lithium Acceptance" -c user.email="acceptance@localhost" commit -qm "test: inject startup failure for rollback acceptance"
        git push -q origin main
      ) || roll_ok=0
    fi
    if [ "$roll_ok" -ne 1 ]; then
      fail "$ID_ROLL: cannot push failing commit to fixture repository"
    else
      "$L" app deploy "$ID_ROLL" --watch > "$WORK_DIR/deploy-$ID_ROLL-bad.out" 2>&1
      bad_rc=$?
      if [ "$bad_rc" -ne 0 ] && grep -qE 'deployment .*: rolling_back' "$WORK_DIR/deploy-$ID_ROLL-bad.out" && grep -qE 'deployment .*: failed' "$WORK_DIR/deploy-$ID_ROLL-bad.out"; then
        pass "$ID_ROLL: failing deployment rolled back automatically"
      else
        fail "$ID_ROLL: failing deployment did not roll back as expected (rc=$bad_rc)"
        tail -5 "$WORK_DIR/deploy-$ID_ROLL-bad.out" | sed 's/^/    /'
      fi
      roll_url="http://127.0.0.1:$PORT_ROLL"
      if wait_http "$roll_url/healthz" 200 20; then
        pass "$ID_ROLL: application serves the previous release after automatic rollback"
      else
        fail "$ID_ROLL: application is not serving after automatic rollback"
      fi
      if systemctl is-active --quiet "lithium-app-$ID_ROLL"; then
        pass "$ID_ROLL: unit is active after automatic rollback"
      else
        fail "$ID_ROLL: unit is not active after automatic rollback"
      fi
      if "$L" app rollback "$ID_ROLL" "$roll_dep1" > "$WORK_DIR/rollback-manual.out" 2>&1; then
        rollback_id=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("deployment",{}).get("id") or d.get("id",""))' "$WORK_DIR/rollback-manual.out" 2>/dev/null || true)
        rollback_done=0
        if [ -n "$rollback_id" ]; then
          for _ in $(seq 1 60); do
            if grep -qE 'Deployment finished successfully' "/var/lib/lithium/logs/deployments/$rollback_id.log" 2>/dev/null; then
              rollback_done=1
              break
            fi
            sleep 1
          done
        fi
        if [ "$rollback_done" -eq 1 ]; then
          pass "$ID_ROLL: manual rollback deployment finished successfully"
        else
          fail "$ID_ROLL: manual rollback deployment did not finish successfully"
        fi
      else
        fail "$ID_ROLL: manual rollback command failed"
        tail -4 "$WORK_DIR/rollback-manual.out" | sed 's/^/    /'
      fi
      if wait_http "$roll_url/healthz" 200 20 && systemctl is-active --quiet "lithium-app-$ID_ROLL"; then
        pass "$ID_ROLL: application is active after manual rollback"
      else
        fail "$ID_ROLL: application is not active after manual rollback"
      fi
    fi
  fi
fi

echo
if summary; then
  exit 0
else
  exit 1
fi
