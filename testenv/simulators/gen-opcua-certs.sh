#!/usr/bin/env bash
# Throwaway OPC UA certificates for the test server and test clients. Output: testenv/simulators/certs/
# (git-ignored; never commit, never use outside tests). Creates:
#   server.{key.pem,pem,der}                      the test server
#   client.{key.pem,pem,der}                  a trusted client  (copied into trusted/)
#   untrusted.{key.pem,pem,der}               a client the server does NOT trust (fail-closed test)
#   trust/server.pem                      what a Heptgon client puts in its trust_store
set -euo pipefail
dir="$(cd "$(dirname "$0")" && pwd)/certs"
mkdir -p "$dir/trusted" "$dir/trust"
cd "$dir"
if [[ -f server.der && "${1:-}" != "--force" ]]; then echo "certs already exist in $dir"; exit 0; fi
mk() { # name application-uri
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=$1/O=Heptgon Test" \
    -keyout "$1.key.pem" -out "$1.pem" \
    -addext "subjectAltName=URI:$2,DNS:localhost,DNS:host.docker.internal,IP:127.0.0.1" \
    -addext "keyUsage=digitalSignature,nonRepudiation,keyEncipherment,dataEncipherment,keyCertSign" \
    -addext "extendedKeyUsage=serverAuth,clientAuth" 2>/dev/null
  openssl x509 -in "$1.pem" -outform der -out "$1.der"
  chmod 644 "$1.key.pem"   # the container user must read it; these keys protect nothing
}
mk server "urn:heptgon:test-server"
mk client "urn:heptgon:test-client"
mk untrusted "urn:heptgon:untrusted-client"
cp client.der trusted/client.der
cp server.pem trust/server.pem
echo "wrote test certificates to $dir"
