#!/usr/bin/env bash
# Read-only proof (FR-M07, plan section 6.5): fails when a test server logged a write, method call
# or control request. The servers log such a request as {"WRITE": true, ...}.
# usage: testenv/check-no-writes.sh <container> [<container> ...]
set -u
bad=0
for c in "$@"; do
  logs=$(docker logs "$c" 2>&1) || { echo "cannot read the log of $c" >&2; exit 2; }
  if [ -z "$logs" ]; then echo "$c: empty log (did the server start?)" >&2; bad=1; continue; fi
  n=$(printf '%s\n' "$logs" | grep -c '"WRITE": *true' || true)
  seen=$(printf '%s\n' "$logs" | grep -c . || true)
  if [ "$n" -ne 0 ]; then
    echo "$c: $n write or control requests logged" >&2
    printf '%s\n' "$logs" | grep '"WRITE": *true' | head -5 >&2
    bad=1
  else
    echo "$c: 0 write or control requests in $seen log lines"
  fi
done
exit $bad
