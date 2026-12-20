#!/usr/bin/env bash
# Runs the Sparkplug end-to-end tests against the test broker, keeps what the broker saw, and
# checks every capture with the independent decoder (official Tahu definition, validator.py).
# Needs: the test broker (just testenv-up), the dev container image, and Docker for the decoder.
# Inside the dev container (CI) set DECODER_ONLY=1 and run the replay step with python3 directly.
set -euo pipefail
cd "$(dirname "$0")/../.."
captures="testenv/sparkplug/captures"
rm -rf "$captures"
mkdir -p "$captures"

docker compose -f .devcontainer/compose.yml run --rm -T \
  -e HEPTGON_REQUIRE_BROKER=1 -e HEPTGON_TEST_MQTT_HOST=host.docker.internal \
  -e HEPTGON_SPARKPLUG_CAPTURE_DIR="/workspace/$captures" dev \
  cargo test -p heptgond --test sparkplug

status=0
for f in "$captures"/*.txt; do
  echo "== $f"
  docker compose -f testenv/compose/docker-compose.yml --profile tools run --rm -T \
    -v "$PWD/$captures:/captures:ro" sparkplug-tools replay --file "/captures/$(basename "$f")" || status=1
done
exit "$status"
