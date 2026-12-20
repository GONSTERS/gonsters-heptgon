#!/usr/bin/env bash
# Resource sampling for NFR-03 (plan section 6.6). Run inside the dev container with the test broker
# and the Modbus test server reachable:
#   HEPTGON_TEST_MQTT_HOST=host.docker.internal HEPTGON_TEST_MODBUS=host.docker.internal:15020 \
#     testenv/measure-resources.sh
# Builds a release heptgond, runs it twice (1 simulated point; then 100 Modbus connections with
# 200 points each = 20,000 points, polled every 1 s) and prints resident memory, CPU time and the
# published rate. (The config file limit is 1 MiB, so the 20,000 points are written compactly.) It reports what it measured; it is not a pass/fail claim and not NFR-01 evidence.
set -eu
cd "$(dirname "$0")/.."
MQTT_HOST=${HEPTGON_TEST_MQTT_HOST:-127.0.0.1}
MODBUS=${HEPTGON_TEST_MODBUS:?set HEPTGON_TEST_MODBUS=host:port}
MB_HOST=${MODBUS%:*}; MB_PORT=${MODBUS##*:}
cargo build --release -p heptgond >/dev/null 2>&1
BIN=target/release/heptgond
WORK=$(mktemp -d)
trap 'kill "$PID" 2>/dev/null || true; rm -rf "$WORK"' EXIT

header() {
cat <<EOF
node:
  id: edge-res
  enterprise: res$$
  site: demo
  hierarchy: [line, asset]
  api: { bind: '127.0.0.1:18090', token_file: $WORK/token }
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://$MQTT_HOST:11883
    qos: 1
    queue: { overflow: drop_oldest }
connections:
EOF
}

sample() { # label seconds
  sleep "$2"; if ! kill -0 "$(cat "$WORK/pid")" 2>/dev/null; then echo "daemon exited:" >&2; tail -5 "$WORK/log" >&2; exit 1; fi
  PID=$(cat "$WORK/pid")
  rss=$(awk '/VmRSS/ {printf "%.1f", $2/1024}' /proc/$PID/status)
  cpu1=$(awk '{print $14+$15}' /proc/$PID/stat); sleep 20
  cpu2=$(awk '{print $14+$15}' /proc/$PID/stat); rss2=$(awk '/VmRSS/ {printf "%.1f", $2/1024}' /proc/$PID/status)
  tok=$(cat "$WORK/token")
  pub=$(curl -s -H "Authorization: Bearer $tok" http://127.0.0.1:18090/v1/sinks | tr ',' '\n' | grep -m1 '"published"' || true)
  hz=$(getconf CLK_TCK)
  echo "$1: RSS ${rss} MiB after $2 s, ${rss2} MiB after +20 s; CPU $(( (cpu2-cpu1)*100/hz/20 )) % of one core over 20 s; $pub"
}

run() { # label config settle
  "$BIN" --config "$WORK/c.yaml" --log-format json >"$WORK/log" 2>&1 & echo $! >"$WORK/pid"; PID=$!
  sample "$1" "$3"
  kill "$PID"; wait "$PID" 2>/dev/null || true
  rm -rf "$WORK/state"
}

export STATE_DIRECTORY="$WORK/state"

{ header; cat <<EOF
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 1000
    points:
      - { path: counter, address: 'counter:step=1', type: int32 }
EOF
} >"$WORK/c.yaml"
run "idle (1 simulated point)" cfg 10

{ header
  for c in $(seq 1 100); do
    printf '  - id: mb%03d\n    connector: modbus\n    asset: line1/mb%03d\n    interval_ms: 1000\n    timeout_ms: 5000\n' "$c" "$c"
    printf '    modbus: { transport: tcp, host: %s, port: %s, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }\n    points:\n' "$MB_HOST" "$MB_PORT"
    for p in $(seq 0 199); do
      printf '    - {path: p%d,address: "hr:%d",type: uint16}\n' "$p" "$((100 + p % 4))"
    done
  done
} >"$WORK/c.yaml"
run "100 Modbus connections, 20,000 points, 1 s" cfg 40
