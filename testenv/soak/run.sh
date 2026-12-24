#!/usr/bin/env bash
# Soak harness for NFR-05. Runs a release heptgond against the test broker with the simulator,
# samples memory, file descriptors, threads and the delivered count every SAMPLE_S seconds into a
# CSV, injects a broker outage every OUTAGE_EVERY_S seconds (optional), and checks the trend at the end.
#
#   DURATION_S=3600 HEPTGON_TEST_MQTT_HOST=127.0.0.1 testenv/soak/run.sh      # a one-hour run
#   DURATION_S=2592000 ... testenv/soak/run.sh                                 # the 30 days of NFR-05
#
# Needs: the test broker (just testenv-up), a release build (cargo build --release -p heptgond), `curl`.
# The outage injector uses a TCP proxy via `socat` (apt install socat). The result is a report in
# OUT_DIR (default ./soak-out): soak.csv and summary.txt. Not a pass/fail claim beyond what the summary says.
set -eu
cd "$(dirname "$0")/../.."
DURATION_S=${DURATION_S:-3600}
SAMPLE_S=${SAMPLE_S:-60}
OUTAGE_EVERY_S=${OUTAGE_EVERY_S:-0}      # 0 = no outages
OUTAGE_S=${OUTAGE_S:-20}
POINTS=${POINTS:-200}                    # per connection; 5 connections
INTERVAL_MS=${INTERVAL_MS:-1000}
MAX_RSS_GROWTH_PCT=${MAX_RSS_GROWTH_PCT:-10}   # last quarter vs second quarter, see summary
MQTT_HOST=${HEPTGON_TEST_MQTT_HOST:-127.0.0.1}
OUT_DIR=${OUT_DIR:-soak-out}
BIN=${BIN:-target/release/heptgond}
[ -x "$BIN" ] || { echo "build first: cargo build --release -p heptgond" >&2; exit 2; }
mkdir -p "$OUT_DIR"; WORK=$(mktemp -d); API=18099; PROXY=18098
PID=""; SOCAT=""
cleanup() { [ -n "$PID" ] && kill "$PID" 2>/dev/null || true; [ -n "$SOCAT" ] && stop_proxy; rm -rf "$WORK"; }
trap cleanup EXIT

# setsid: socat forks one child per connection; an outage must kill the children too, so the
# whole process group goes (kill -- -PID), or an open connection would survive the "outage".
start_proxy() { setsid socat TCP-LISTEN:$PROXY,fork,reuseaddr TCP:"$MQTT_HOST":11883 & SOCAT=$!; }
stop_proxy() { kill -TERM -- "-$SOCAT" 2>/dev/null || kill "$SOCAT" 2>/dev/null || true; }
if [ "$OUTAGE_EVERY_S" -gt 0 ]; then start_proxy; URL="mqtt://127.0.0.1:$PROXY"; else URL="mqtt://$MQTT_HOST:11883"; fi

{
cat <<EOF
node: { id: soak, enterprise: soak$$, site: s, hierarchy: [line, asset], api: { bind: '127.0.0.1:$API', token_file: $WORK/token } }
sinks:
  - id: json-uns
    type: mqtt-json
    url: $URL
    qos: 1
    queue: { overflow: drop_oldest, max_bytes: 256MiB, max_age_s: 86400 }
connections:
EOF
for c in 1 2 3 4 5; do
  printf '  - id: c%d\n    connector: sim\n    asset: line1/a%d\n    interval_ms: %d\n    points:\n' "$c" "$c" "$INTERVAL_MS"
  for p in $(seq 1 "$POINTS"); do
    case $((p % 3)) in
      0) printf '    - { path: p%d, address: "counter:step=1", type: int32 }\n' "$p" ;;
      1) printf '    - { path: p%d, address: "sine:amplitude=50,offset=50,period_s=30", type: float64 }\n' "$p" ;;
      2) printf '    - { path: p%d, address: "toggle:period_s=7", type: bool }\n' "$p" ;;
    esac
  done
done
} >"$WORK/c.yaml"

STATE_DIRECTORY="$WORK/state" "$BIN" --config "$WORK/c.yaml" --log-format json >"$OUT_DIR/daemon.log" 2>&1 &
PID=$!
sleep 5
end_outage() { start_proxy; in_outage=0; next_outage=$(( $(date +%s) + OUTAGE_EVERY_S )); echo "$(date +%s) end" >>"$OUT_DIR/outages.log"; }
: >"$OUT_DIR/outages.log"
echo "epoch_s,rss_mib,fds,threads,delivered,queue_depth,outage" >"$OUT_DIR/soak.csv"
start=$(date +%s); next_outage=$((start + OUTAGE_EVERY_S)); outage_end=0; in_outage=0
tok=$(cat "$WORK/token")
while [ $(( $(date +%s) - start )) -lt "$DURATION_S" ]; do
  kill -0 "$PID" 2>/dev/null || { echo "DAEMON EXITED" | tee "$OUT_DIR/summary.txt"; tail -5 "$OUT_DIR/daemon.log"; exit 1; }
  now=$(date +%s)
  if [ "$OUTAGE_EVERY_S" -gt 0 ]; then
    if [ "$in_outage" = 0 ] && [ "$now" -ge "$next_outage" ]; then stop_proxy; in_outage=1; outage_end=$((now + OUTAGE_S)); echo "$now start" >>"$OUT_DIR/outages.log"; fi
  fi
  rss=$(awk '/VmRSS/ {printf "%.1f", $2/1024}' /proc/$PID/status)
  fds=$(ls /proc/$PID/fd | wc -l); thr=$(awk '/Threads/ {print $2}' /proc/$PID/status)
  sinks=$(curl -s -H "Authorization: Bearer $tok" "http://127.0.0.1:$API/v1/sinks" || true)
  delivered=$(printf '%s' "$sinks" | grep -o '"published":[0-9]*' | head -1 | cut -d: -f2); depth=$(printf '%s' "$sinks" | grep -o '"depth":[0-9]*' | head -1 | cut -d: -f2)
  echo "$now,$rss,$fds,$thr,${delivered:-0},${depth:-0},$in_outage" >>"$OUT_DIR/soak.csv"
  # Sleep in 1 s steps so an outage ends after OUTAGE_S, not at the next sample.
  next_sample=$(( $(date +%s) + SAMPLE_S ))
  while [ "$(date +%s)" -lt "$next_sample" ]; do
    sleep 1
    if [ "$in_outage" = 1 ] && [ "$(date +%s)" -ge "$outage_end" ]; then end_outage; fi
  done
done

# Trend: mean RSS of the second quarter against the last quarter, only samples outside an outage.
awk -F, -v lim="$MAX_RSS_GROWTH_PCT" -v dur="$DURATION_S" '
  NR>1 && $7==0 { t=$1; if (!s) s=t; x=(t-s)/dur
    if (x>=0.25 && x<0.5) { a+=$2; na++ } if (x>=0.75) { b+=$2; nb++ }
    if ($3>fmax) fmax=$3; if ($4>tmax) tmax=$4; if ($2>rmax) rmax=$2 }
  END { if (!na || !nb) { print "SUMMARY: run too short for a trend (need quarters with samples)"; exit 0 }
    ma=a/na; mb=b/nb; g=(mb-ma)/ma*100
    printf "SUMMARY: rss second quarter %.1f MiB, last quarter %.1f MiB, growth %.1f %% (limit %s %%); max rss %.1f MiB, max fds %d, max threads %d\n", ma, mb, g, lim, rmax, fmax, tmax
    print (g>lim) ? "RESULT: growth above the limit" : "RESULT: growth within the limit" }' "$OUT_DIR/soak.csv" | tee "$OUT_DIR/summary.txt"
echo "duration ${DURATION_S}s, samples every ${SAMPLE_S}s, outages every ${OUTAGE_EVERY_S}s (0 = none); host: $(uname -srm)" | tee -a "$OUT_DIR/summary.txt"
