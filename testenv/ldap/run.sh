#!/bin/sh
# Test of the directory sign-in against a throwaway OpenLDAP server (test passwords only).
# Run from anywhere on the host; needs Docker. Removes what it started.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
name=hg-test-ldap
ca="$root/testenv/ldap/.ca.pem"

docker run -d --name "$name" --hostname localhost -e LDAP_TLS_VERIFY_CLIENT=never \
  osixia/openldap:1.5.0 >/dev/null
trap 'docker rm -f "$name" >/dev/null; rm -f "$ca"' EXIT

# The image starts a temporary server first; wait for the one that stays.
i=0
until docker logs "$name" 2>&1 | grep -q 'slapd starting' &&
  docker exec "$name" ldapsearch -x -H ldap://localhost -b dc=example,dc=org \
    -D cn=admin,dc=example,dc=org -w admin >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 60 ] || { docker logs "$name" | tail -20; exit 1; }
  sleep 1
done
docker exec -i "$name" ldapadd -x -H ldap://localhost -D cn=admin,dc=example,dc=org -w admin \
  <"$root/testenv/ldap/people.ldif" >/dev/null
# A link in the image, so read it rather than copy it.
docker exec "$name" cat /container/service/slapd/assets/certs/ca.crt >"$ca"

# In the network of the server, so it is `localhost`, the name its certificate is for.
docker run --rm --network "container:$name" \
  -v "$root:/workspace" -v heptgon-dev_cargo-registry:/usr/local/cargo/registry \
  -v heptgon-dev_target:/workspace/target -w /workspace \
  -e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
  -e HEPTGON_TEST_LDAP=1 -e HEPTGON_TEST_LDAP_CA=/workspace/testenv/ldap/.ca.pem \
  heptgon-dev:local cargo test --offline -j 4 -p heptgon-ui --test ldap -- --nocapture
