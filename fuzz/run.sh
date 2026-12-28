#!/bin/sh
# Fuzz every decoder for a while. Run from the repository root:
#   fuzz/run.sh [seconds per target] [target ...]
# Findings are written to fuzz/artifacts/<target>/, the corpus to fuzz/corpus/<target>/.
set -eu
seconds=${1:-60}
[ $# -gt 0 ] && shift
image=heptgon-fuzz:local
docker image inspect "$image" >/dev/null 2>&1 || docker build --network "${FUZZ_NETWORK:-default}" -t "$image" -f fuzz/Dockerfile fuzz
exec docker run --rm --cpus 4 --network "${FUZZ_NETWORK:-bridge}" --name heptgon-fuzz-run \
  -v "$PWD":/workspace \
  -v heptgon-dev_cargo-registry:/usr/local/cargo/registry \
  -v heptgon-fuzz_target:/workspace/fuzz/target \
  -w /workspace "$image" sh -c '
    seconds=$1; shift
    [ $# -gt 0 ] || set -- $(cargo "+$FUZZ_TOOLCHAIN" fuzz list)
    failed=""
    # cargo-fuzz defaults to the triple it was built for, which need not be installed.
    triple=$(rustc "+$FUZZ_TOOLCHAIN" -vV | sed -n "s/^host: //p")
    for target in "$@"; do
      if cargo "+$FUZZ_TOOLCHAIN" fuzz run -j 1 --target "$triple" "$target" -- \
          -max_total_time="$seconds" -max_len=4096 -timeout=5 -rss_limit_mb=1024 -print_final_stats=1 \
          >"/tmp/$target.log" 2>&1; then
        echo "ok   $target $(grep -o "number_of_executed_units: [0-9]*" "/tmp/$target.log")"
      else
        echo "FAIL $target"; tail -n 60 "/tmp/$target.log"; failed="$failed $target"
      fi
    done
    [ -z "$failed" ] || { echo "failed:$failed"; exit 1; }
  ' run "$seconds" "$@"
