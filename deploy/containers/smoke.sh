#!/usr/bin/env bash
# Smoke test of the OCI image (NFR-06): non-root, read-only root, healthy, publishes to a broker.
# Needs the test broker (just testenv-up) and an image: IMAGE=heptgon:dev (default).
set -euo pipefail
IMAGE="${IMAGE:-heptgon:dev}"
BROKER_HOST="${BROKER_HOST:-host.docker.internal}"   # as seen from inside a container
BROKER_PORT="${BROKER_PORT:-11883}"
NAME="heptgon-smoke-$$"
dir="$(mktemp -d)"
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$dir"' EXIT

cat > "$dir/heptgon.yaml" <<YAML
node: { id: smoke, enterprise: smoke$$, site: demo, hierarchy: [line, asset], api: { bind: '127.0.0.1:8080' } }
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://$BROKER_HOST:$BROKER_PORT
    qos: 1
    queue: { overflow: drop_oldest }
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 500
    points:
      - { path: temp, address: 'sine:amplitude=5,offset=20,period_s=60', type: float64 }
YAML
chmod 0644 "$dir/heptgon.yaml"

# DOCKER_RUN_ARGS="--network host" lets a CI runner reach a broker bound to its loopback.
# shellcheck disable=SC2086
docker run -d --name "$NAME" ${DOCKER_RUN_ARGS:-} --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
  -v "$dir/heptgon.yaml:/etc/heptgon/heptgon.yaml:ro" "$IMAGE" >/dev/null

echo "uid: $(docker exec "$NAME" id -u)"
[ "$(docker exec "$NAME" id -u)" != 0 ] || { echo "FAIL: runs as root"; exit 1; }

# healthy within 60 s (HEALTHCHECK start-period is 15 s, so also run the check by hand)
for _ in $(seq 1 30); do
  if docker exec "$NAME" heptgonctl status --config /etc/heptgon/heptgon.yaml >/dev/null 2>&1; then ok=1; break; fi
  sleep 2
done
[ "${ok:-0}" = 1 ] || { echo "FAIL: not healthy"; docker logs "$NAME" | tail -20; exit 1; }
echo "healthy"

# a message reached the broker
if command -v mosquitto_sub >/dev/null; then
  got="$(mosquitto_sub -h "${BROKER_LOCAL_HOST:-127.0.0.1}" -p "$BROKER_PORT" -t "smoke$$/#" -C 1 -W 20 || true)"
else
  got="$(docker exec "${BROKER_CONTAINER:-heptgon-testenv-mosquitto-1}" mosquitto_sub -h 127.0.0.1 -p 1883 -t "smoke$$/#" -C 1 -W 20 || true)"
fi
[ -n "$got" ] || { echo "FAIL: no message on the broker"; docker logs "$NAME" | tail -20; exit 1; }
echo "message: $got" | cut -c1-160

# the root filesystem is read-only
if docker exec "$NAME" sh -c 'touch /usr/x' 2>/dev/null; then echo "FAIL: root fs is writable"; exit 1; fi
echo "read-only root: ok"
docker stop -t 20 "$NAME" >/dev/null
echo "exit code after SIGTERM: $(docker inspect -f '{{.State.ExitCode}}' "$NAME")"
echo "SMOKE OK"
