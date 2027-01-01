#!/bin/bash
# Opens a build in the real Chromium 56, the engine of Samsung TVs from 2018 (Tizen 4), and takes pictures.
#   open.sh <name> <address after the slash> [key, seconds, or "shot"]...
#   FIRST=2.6 open.sh home '?view=tv&chrome=0&profile=alex#/home' Down 1.0 shot
# Build to open: DIST (default ../dist-t4). Pictures: OUT (default ../out56). Browser: CHROME56, unpacked from
# https://commondatastorage.googleapis.com/chromium-browser-snapshots/Linux_x64/433062/chrome-linux.zip
# sha256 5e2e38ffbed6ff9bef287026c8d2628b12b5a43b5bf7c235bfa182e7fd5d213f
# No network inside, at most 3 GB, 3 processors (or what the machine has) and 90 seconds.
here=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$here/../out56}; mkdir -p "$OUT"; chmod 777 "$OUT"
docker image inspect couch-chrome56:1 >/dev/null 2>&1 || docker build -q -t couch-chrome56:1 "$here"
cpus=$(docker info --format '{{.NCPU}}'); [ "$cpus" -le 3 ] || cpus=3
timeout 90 docker run --rm --network none --shm-size 1g --memory 3g --cpus "$cpus" -e FIRST=${FIRST:-7} -v "${DIST:-$here/../dist-t4}:/site:ro" -v "${CHROME56:-/tmp/chrome56/bin/chrome-linux}:/c:ro" -v "$here/inside.sh:/go.sh:ro" -v "$(realpath "$OUT"):/out" couch-chrome56:1 /go.sh "$@" 2>&1 | grep -v "postMessage\|viewport-fit\|Slow network"
