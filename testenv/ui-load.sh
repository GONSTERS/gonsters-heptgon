#!/usr/bin/env bash
# What the web UI costs heptgond (FR-U01): throughput, p95 latency, memory and CPU of the daemon without
# the UI, and with the UI and one and ten browsers. Run inside the dev container, with the test broker
# reachable and nothing else to do on the machine:
#   HEPTGON_TEST_MQTT_HOST=host.docker.internal testenv/ui-load.sh
# MCP=1 turns the MCP endpoint of the UI on; no agent asks anything. CASES ("0 1 10") are the numbers of
# browsers; "idle" is the UI running with none, and 0 is without the UI.
# Options: ROUNDS (3), and those of crates/heptgond/tests/bench.rs, which measures: BENCH_POINTS (1000),
# BENCH_INTERVAL_MS (100), BENCH_SECONDS (30). Offer less than the broker takes to compare latency and
# memory, and more to compare throughput; when more is offered, latency is only the length of the queue.
# A "browser" is a client that signs in over TLS and asks what the page of a connection with 200 rows
# asks, at its pace. It draws nothing, because real browsers run on other machines.
# It reports what it measured; it is not a pass/fail claim and not NFR evidence.
set -eu
cd "$(dirname "$0")/.."
ROUNDS=${ROUNDS:-3}
export BENCH_SECONDS=${BENCH_SECONDS:-30} BENCH_POINTS=${BENCH_POINTS:-1000} BENCH_INTERVAL_MS=${BENCH_INTERVAL_MS:-100}
export HEPTGON_REQUIRE_BROKER=1
read -ra CASES <<<"${CASES:-0 1 10}"
LISTEN=127.0.0.1:18443

cargo build --release -p heptgon-ui 2>/dev/null
BENCH=$(cargo test --release -p heptgond --test bench --no-run 2>&1 | sed -n 's/.*(\(.*\))$/\1/p')
UI=target/release/heptgon-ui
WORK=$(mktemp -d)
PIDS=()
stop() {
  for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; done
  PIDS=()
}
trap 'stop; rm -rf "$WORK"' EXIT

settings() { # port of the daemon's API, its token file
  cat >"$WORK/ui.yaml" <<YAML
listen: $LISTEN
hosts: [127.0.0.1]
api: 127.0.0.1:$1
token_file: $2
state_dir: $WORK/ui
tls: { cert: $WORK/ui/cert.pem, key: $WORK/ui/key.pem }
YAML
  if [ -n "${MCP:-}" ]; then echo 'mcp: { enabled: true }' >>"$WORK/ui.yaml"; fi
}
mkdir "$WORK/ui"
settings 8080 /none
"$UI" cert create --host 127.0.0.1 --config "$WORK/ui.yaml" >/dev/null
PASSWORD=$(head -c 24 /dev/urandom | base64)
export PASSWORD
for i in $(seq 1 10); do
  echo "$PASSWORD" | "$UI" user add "user$i" --role engineer --password-stdin --config "$WORK/ui.yaml"
done

cat >"$WORK/browsers.mjs" <<'JS'
import { Agent, request } from 'node:https';
const [host, port] = process.argv[2].split(':');
let answers = 0;
let failures = 0;
async function browser(user) {
  // As many connections as a browser opens to one server.
  const agent = new Agent({ keepAlive: true, maxSockets: 6, rejectUnauthorized: false });
  let cookie = '';
  const ask = (method, path, body) =>
    new Promise((done, failed) => {
      const headers = { Origin: `https://${host}:${port}`, Cookie: cookie, 'Content-Type': 'application/json' };
      const sent = request({ agent, host, port, method, path, headers }, (answer) => {
        cookie = answer.headers['set-cookie']?.[0].split(';')[0] ?? cookie;
        const ok = answer.statusCode < 300;
        answer.resume().on('end', () => (ok ? done() : failed(new Error(`${path}: ${answer.statusCode}`))));
      });
      sent.on('error', failed).end(body);
    });
  const every = async (ms, path) => {
    for (;;) {
      await ask('GET', path).then(() => answers++, (e) => { failures++; console.error(String(e)); });
      await new Promise((next) => setTimeout(next, ms));
    }
  };
  await ask('POST', '/api/login', JSON.stringify({ user, password: process.env.PASSWORD }));
  await ask('GET', '/api/config');
  every(2000, '/api/status');
  every(2000, '/api/connections/c0/values?q=&offset=0&limit=200');
  every(5000, '/api/events?after=0');
  every(5000, '/api/audit?after=0');
}
process.on('SIGTERM', () => {
  console.log(`answers=${answers} failures=${failures}`);
  process.exit();
});
for (let i = 1; i <= Number(process.argv[3]); i++) await browser(`user${i}`);
JS

run() { # number of browsers, or idle
  rm -rf "$WORK/tmp"; mkdir "$WORK/tmp"
  local browsers='-'
  TMPDIR=$WORK/tmp BENCH_OUT=$WORK/out "$BENCH" --ignored --exact throughput_latency_and_memory >"$WORK/log" 2>&1 &
  local bench=$! token topics
  until token=$(ls "$WORK"/tmp/bench*/token 2>/dev/null); do kill -0 "$bench"; sleep 0.2; done
  topics=$(basename "$(dirname "$token")")
  if [ "$1" != 0 ]; then
    settings "$(sed -n "s/.*bind: '127.0.0.1:\([0-9]*\)'.*/\1/p" "$(dirname "$token")/config.yaml")" "$token"
    "$UI" serve --config "$WORK/ui.yaml" 2>"$WORK/ui.log" & PIDS+=($!)
    until "$UI" health --config "$WORK/ui.yaml" 2>/dev/null; do kill -0 "${PIDS[0]}" || { cat "$WORK/ui.log" >&2; exit 1; }; sleep 0.1; done
    if [ "$1" != idle ]; then node "$WORK/browsers.mjs" "$LISTEN" "$1" >"$WORK/browsers" 2>&1 & PIDS+=($!); fi
    # Shortly before the daemon ends, so that no request fails for that reason.
    sleep "$((BENCH_SECONDS + 8))"
    # Still there at the end.
    kill -0 "${PIDS[0]}"
    if [ "$1" != idle ]; then
      kill "${PIDS[1]}"; wait "${PIDS[1]}" || { cat "$WORK/browsers" >&2; exit 1; }
      browsers=$(tail -1 "$WORK/browsers")
      grep -q ' failures=0$' "$WORK/browsers" || { cat "$WORK/browsers" >&2; exit 1; }
    fi
  fi
  wait "$bench" || { cat "$WORK/log" >&2; exit 1; }
  stop
  # The broker may be shared, so nothing stays on it.
  mosquitto_sub -h "${HEPTGON_TEST_MQTT_HOST:-127.0.0.1}" -p 11883 -t "$topics/#" --retained-only --remove-retained -W 5 >/dev/null 2>&1 || true
  # delivered/s, p95 ms, peak RSS MiB, CPU %
  sed -n -e 's/.*delivered=\([0-9]*\).*/\1/p' -e 's/.*p95=\([0-9]*\).*/\1/p' \
    -e 's/.*peak_in_window=\([0-9.]*\).*cpu=\([0-9]*\)%.*/\1 \2/p' "$WORK/out" | tr '\n' ' ' >"$WORK/line"
  echo "$1 $(cat "$WORK/line")" >>"$WORK/results"
  echo "round $round, $1 browsers: delivered/s, p95 ms, peak RSS MiB, CPU %: $(cat "$WORK/line")($browsers)"
}

echo "$(uname -m), $(nproc) CPUs, limit $(cat /sys/fs/cgroup/cpu.max 2>/dev/null || echo unknown), load $(cut -d' ' -f1-3 /proc/loadavg)"
echo "$BENCH_POINTS points every $BENCH_INTERVAL_MS ms, $BENCH_SECONDS s, $ROUNDS rounds"
for round in $(seq 1 "$ROUNDS"); do
  # Another case is first in each round, so that a slow minute does not hit always the same one.
  for i in "${!CASES[@]}"; do run "${CASES[(i + round - 1) % ${#CASES[@]}]}"; done
done
echo "median (lowest to highest)"
for n in "${CASES[@]}"; do
  line="$n browsers:"; [ "$n" = 0 ] && line="no UI:"
  column=2
  for name in 'delivered/s' 'p95 ms' 'RSS MiB' 'CPU %'; do
    line+=$(awk -v n="$n" -v c="$column" '$1 == n {print $c}' "$WORK/results" | sort -g |
      awk -v name="$name" '{v[NR]=$1} END {m = NR % 2 ? v[(NR+1)/2] : (v[NR/2]+v[NR/2+1])/2; printf "  %s %s (%s to %s)", name, m, v[1], v[NR]}')
    column=$((column + 1))
  done
  echo "$line"
done
