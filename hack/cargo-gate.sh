#!/usr/bin/env bash
# Run cargo while holding one of a few machine-wide slots, so builds started side by side
# (several checkouts, several agents) never run more than that many at once.
#
#   hack/cargo-gate.sh test -p muxus-ssh --lib --tests
#
#   MUXUS_CARGO_SLOTS   builds that may run at once (default 3)
#   MUXUS_CARGO_JOBS    jobs of one build (default: cores / slots)
#
# A build that finds every slot taken waits for one. The slots are lock files in
# /tmp/muxus-cargo-gate-<uid>; a slot is free again as soon as its cargo ends, however it ends.

set -euo pipefail

slots="${MUXUS_CARGO_SLOTS:-3}"
jobs="${MUXUS_CARGO_JOBS:-$(( $(nproc) / slots ))}"
dir="/tmp/muxus-cargo-gate-$(id -u)"
mkdir -p "$dir"

waited=0
while :; do
  for slot in $(seq 1 "$slots"); do
    exec {fd}>"$dir/slot$slot.lock"
    if flock -n "$fd"; then
      [[ $waited -eq 0 ]] || echo "cargo-gate: slot $slot after ${waited}s" >&2
      # The lock stays with this shell only: cargo and what it starts do not inherit it.
      status=0
      CARGO_BUILD_JOBS="$jobs" cargo "$@" {fd}>&- || status=$?
      exit "$status"
    fi
    exec {fd}>&-
  done
  [[ $waited -ne 0 ]] || echo "cargo-gate: all $slots slots busy, waiting" >&2
  sleep 3
  waited=$((waited + 3))
done
