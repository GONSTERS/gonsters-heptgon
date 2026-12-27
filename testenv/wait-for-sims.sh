#!/usr/bin/env bash
# Waits until the protocol test servers accept TCP connections (compose --wait only waits for the
# containers to run). usage: testenv/wait-for-sims.sh [seconds]
set -eu
limit=${1:-90}
for port in 15020 14840 14841 11102 15007 11001 15000 12000 12404 14898 14818 19600 18501 19094 18080 15433; do
  end=$((SECONDS + limit))
  until (echo > "/dev/tcp/127.0.0.1/$port") 2>/dev/null; do
    if [ "$SECONDS" -ge "$end" ]; then echo "port $port did not open within ${limit}s" >&2; exit 1; fi
    sleep 1
  done
  echo "port $port is open"
done
