#!/usr/bin/env bash
# Measure the idle RSS of lithiumd on Linux.
#
# The daemon is started with temporary directories and a loopback port, with
# no privileged helper running. This isolates the control-plane footprint. The
# script prints the measured VmRSS after an idle period and cleans up.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "bench-idle.sh requires Linux (/proc is used for RSS measurement)" >&2
  exit 1
fi

BIN="${LITHIUMD_BIN:-$ROOT/target/release/lithiumd}"
if [[ ! -x "$BIN" ]]; then
  echo "building release binary..."
  cargo build --workspace --release
fi
if [[ ! -x "$BIN" ]]; then
  echo "lithiumd release binary not found at $BIN" >&2
  exit 1
fi

PORT="${LITHIUM_BENCH_PORT:-18080}"
if ! [[ "$PORT" =~ ^[0-9]+$ ]]; then
  echo "LITHIUM_BENCH_PORT must be numeric" >&2
  exit 1
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/lithium-bench.XXXXXX")"
PID=""
cleanup() {
  if [[ -n "$PID" ]] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

export LITHIUM_BIND="127.0.0.1:${PORT}"
export LITHIUM_DATA_DIR="$WORK/data"
export LITHIUM_ETC_DIR="$WORK/etc"
export LITHIUM_RUN_DIR="$WORK/run"
export LITHIUM_LOG="${LITHIUM_LOG:-warn}"

"$BIN" >"$WORK/lithiumd.log" 2>&1 &
PID=$!

ready=0
for _ in $(seq 1 50); do
  if ! kill -0 "$PID" 2>/dev/null; then
    echo "lithiumd exited during startup:" >&2
    cat "$WORK/lithiumd.log" >&2
    exit 1
  fi
  if (exec 3<>"/dev/tcp/127.0.0.1/${PORT}") 2>/dev/null; then
    exec 3>&- 2>/dev/null || true
    ready=1
    break
  fi
  sleep 0.1
done
if [[ "$ready" != 1 ]]; then
  echo "lithiumd did not become ready on 127.0.0.1:${PORT}" >&2
  cat "$WORK/lithiumd.log" >&2
  exit 1
fi

IDLE_SECS="${LITHIUM_BENCH_IDLE_SECS:-10}"
if ! [[ "$IDLE_SECS" =~ ^[0-9]+$ ]]; then
  echo "LITHIUM_BENCH_IDLE_SECS must be numeric" >&2
  exit 1
fi
sleep "$IDLE_SECS"

RSS_LINE="$(grep -E '^VmRSS:' "/proc/$PID/status" || true)"
if [[ -z "$RSS_LINE" ]]; then
  echo "cannot read VmRSS for pid $PID" >&2
  exit 1
fi
THREADS="$(grep -E '^Threads:' "/proc/$PID/status" | awk '{print $2}')"
OPEN_FDS="$(ls "/proc/$PID/fd" 2>/dev/null | wc -l | tr -d ' ')"
echo "binary: $BIN"
echo "kernel: $(uname -srmo)"
echo "idle seconds: $IDLE_SECS"
echo "$RSS_LINE"
echo "threads: ${THREADS:-unknown}"
echo "open fds: ${OPEN_FDS:-unknown}"
