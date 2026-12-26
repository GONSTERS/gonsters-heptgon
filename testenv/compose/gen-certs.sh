#!/usr/bin/env bash
# Generate a throwaway CA and broker certificate for the test environment.
# Output goes to testenv/compose/certs/ (git-ignored). Never use these outside tests.
set -euo pipefail
dir="$(cd "$(dirname "$0")" && pwd)/certs"
mkdir -p "$dir"
cd "$dir"
if [[ -f server.crt && "${1:-}" != "--force" ]]; then
  echo "certs already exist in $dir (use --force to regenerate)"
  exit 0
fi
openssl req -x509 -newkey rsa:3072 -nodes -days 365 -subj "/CN=Heptgon Test CA" \
  -keyout ca.key -out ca.crt 2>/dev/null
openssl req -newkey rsa:3072 -nodes -subj "/CN=localhost" \
  -keyout server.key -out server.csr 2>/dev/null
printf 'subjectAltName=DNS:localhost,DNS:mosquitto,DNS:postgres-sim,DNS:host.docker.internal,IP:127.0.0.1\n' > san.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 \
  -extfile san.ext -out server.crt 2>/dev/null
rm -f server.csr san.ext ca.srl
# Mosquitto runs as uid 1883 in the container and must be able to read the key.
chmod 644 ca.crt server.crt server.key
chmod 600 ca.key
echo "wrote test certificates to $dir"
