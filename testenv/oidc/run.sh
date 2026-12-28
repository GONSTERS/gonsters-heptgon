#!/bin/sh
# Test of the sign-in through an OpenID provider against a throwaway Dex.
# Run from anywhere on the host; needs Docker. Removes what it started.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
name=hg-test-dex

docker run -d --name "$name" -v "$root/testenv/oidc/dex.yaml:/etc/dex/test.yaml:ro" \
  ghcr.io/dexidp/dex:v2.41.1 dex serve /etc/dex/test.yaml >/dev/null
trap 'docker rm -f "$name" >/dev/null' EXIT
i=0
until docker logs "$name" 2>&1 | grep -q 'listening on'; do
  i=$((i + 1))
  [ "$i" -lt 30 ] || { docker logs "$name" | tail -20; exit 1; }
  sleep 1
done

# In the network of the provider, so it is 127.0.0.1 and needs no TLS.
docker run --rm --network "container:$name" \
  -v "$root:/workspace" -v heptgon-dev_cargo-registry:/usr/local/cargo/registry \
  -v heptgon-dev_target:/workspace/target -w /workspace \
  -e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
  -e HEPTGON_TEST_OIDC=http://127.0.0.1:5556/dex \
  heptgon-dev:local cargo test --offline -j 4 -p heptgon-ui --test oidc
