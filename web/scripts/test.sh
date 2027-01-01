#!/bin/sh
# Runs the tests in a box of their own: ./scripts/test.sh [options and files of node --test]
# A check that runs away ends alone at 1.5 GB, and does not take the machine with it.
cd "$(dirname "$0")/.." || exit 1
[ $# -gt 0 ] || set -- test/*.test.mjs
export NODE_OPTIONS="--max-old-space-size=${COUCH_TEST_MB:-1500}"
if command -v systemd-run >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  exec systemd-run --user --scope --quiet -p MemoryMax=3G -p MemorySwapMax=0 nice -n 19 node --test --test-concurrency=2 "$@"
fi
exec nice -n 19 node --test --test-concurrency=2 "$@"
