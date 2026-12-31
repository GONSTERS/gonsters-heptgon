#!/usr/bin/env bash
# Smoke test of the OCI image (NFR-06): non-root, read-only root, healthy, publishes to a broker.
# Needs the test broker (just testenv-up) and an image: IMAGE=heptgon:dev (default).
# With UI_IMAGE=heptgon-ui:dev it also runs both images with compose.yaml, as docs/ui.md describes (FR-U01).
set -euo pipefail
IMAGE="${IMAGE:-heptgon:dev}"
BROKER_HOST="${BROKER_HOST:-host.docker.internal}"   # as seen from inside a container
BROKER_PORT="${BROKER_PORT:-11883}"
NAME="heptgon-smoke-$$"
UI_PORT="${UI_PORT:-18443}"
dir="$(mktemp -d)"
here="$(cd "$(dirname "$0")" && pwd)"
compose() {
  HEPTGON_IMAGE="$IMAGE" HEPTGON_UI_IMAGE="$UI_IMAGE" HEPTGON_UI_PORT="$UI_PORT" \
    docker compose --progress quiet -p "$NAME" -f "$dir/compose.yaml" "$@"
}
cleanup() {
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  [ -z "${UI_IMAGE:-}" ] || compose down -v >/dev/null 2>&1 || true
  rm -rf "$dir"
}
trap cleanup EXIT

# The images carry the licence, the notice and the third party texts (NFR-06).
licences() { # image, directory name
  docker run --rm --read-only --entrypoint /bin/sh "$1" -c \
    "cd /usr/share/doc/$2 && test -s LICENSE && test -s NOTICE && test -s THIRD-PARTY-LICENSES" \
    || { echo "FAIL: $1 lacks a licence file"; exit 1; }
}
licences "$IMAGE" heptgon
[ -z "${UI_IMAGE:-}" ] || licences "$UI_IMAGE" heptgon-ui
echo "licence files in the image: ok"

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

if [ -z "${UI_IMAGE:-}" ]; then
  echo "SMOKE OK (heptgon-ui not tested: UI_IMAGE is not set)"
  exit 0
fi

echo "== heptgon-ui"
cp "$here/compose.yaml" "$dir/"
cat > "$dir/heptgon-ui.yaml" <<'YAML'
state_dir: /var/lib/heptgon-ui
listen: 0.0.0.0:8443
hosts: [localhost]
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
YAML
chmod 0644 "$dir/heptgon-ui.yaml"
fail() { echo "FAIL: $*"; compose logs | tail -30; exit 1; }

if docker run --rm --entrypoint sh "$UI_IMAGE" -c 'command -v node || command -v npm || command -v heptgond'; then fail "the image has more than heptgon-ui"; fi
code=0; out="$(compose run --rm -T heptgon-ui serve 2>&1)" || code=$?
[ "$code" = 2 ] && [[ "$out" == *"heptgon-ui user add"* ]] || fail "without users: exit $code: $out"
echo "without users: exit 2 and the command: ok"
password="smoke test $$ password"
echo "$password" | compose run --rm -T heptgon-ui user add admin --role engineer --password-stdin
compose run --rm -T heptgon-ui cert create --host localhost | grep 'SHA-256 fingerprint' || fail "no certificate"
compose up -d || fail "compose up"
# Not `up --wait`: it also waits for heptgond, which is unhealthy without a broker, and BROKER_HOST may be right for
# the network of the first part only. The UI has to work without a broker.
for _ in $(seq 60); do
  health="$(docker inspect -f '{{.State.Health.Status}}' "$(compose ps -q heptgon-ui)")"
  [ "$health" != healthy ] || break
  sleep 1
done
[ "$health" = healthy ] || fail "heptgon-ui is $health"
echo "healthy (the health check of the image)"

in_ui() { compose exec -T heptgon-ui "$@"; }
[ "$(in_ui id -u) $(in_ui id -G)" = "10002 10002 10001" ] || fail "$(in_ui id)"
[ "$(in_ui stat -c %a:%u:%g /run/heptgon /run/heptgon/ui-token | xargs)" = "750:10001:10001 640:10001:10001" ] || fail "$(in_ui ls -la /run/heptgon)"
if in_ui sh -c 'touch /usr/x || touch /run/heptgon/x || rm /run/heptgon/ui-token || ls /var/lib/heptgon' 2>/dev/null; then fail "it can write or see too much"; fi
echo "uid 10002, read-only root and token directory: ok"

in_ui cat /var/lib/heptgon-ui/tls/cert.pem > "$dir/cert.pem"
request() { curl -sS --fail --cacert "$dir/cert.pem" -b "$dir/jar" -c "$dir/jar" "$@"; }
url="https://localhost:$UI_PORT"
page="$(request "$url/")"
[[ "$page" == *"/assets/"* ]] || fail "no web files in the image"
request -H "Origin: $url" -H 'Content-Type: application/json' -d "{\"user\":\"admin\",\"password\":\"$password\"}" "$url/api/login" || fail "sign-in"
[[ "$(request "$url/api/status")" == *'"version"'* ]] || fail "no status from heptgond"
echo "pages, sign-in and status over TLS: ok"
echo "SMOKE OK"
