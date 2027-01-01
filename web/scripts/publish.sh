#!/usr/bin/env bash
# Puts the page live: scripts/publish.sh <folder the web server shows> [--dry]
# The sample films (art/, data/) stay home. Faces, the copy for old TVs and the Android app (app/, tv.apk) live in the same folder and are never touched.
# version.json goes last: devices look at it to see that there is something new, so everything else must be there before it.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
live="$(readlink -f "${1:?usage: scripts/publish.sh <live folder> [--dry]}")"
dry=(); [ "${2:-}" = "--dry" ] && dry=(--dry-run --itemize-changes)
[ -f "$live/index.html" ] || { echo "no Couch page in $live" >&2; exit 1; }

stage="$(mktemp -d)"; trap 'rm -r "$stage"' EXIT
rsync -a --exclude=/art/ --exclude=/data/ "$here/site/" "$stage/"
read -r build release <<<"$(node "$here/scripts/stamp.mjs" "$stage" "$live/version.json")"

keep=(--exclude=/avatars/ --exclude=/t56/ --exclude=/app/ --exclude=/tv.apk)
rsync -a --delete --delay-updates "${dry[@]}" "${keep[@]}" --exclude=/files.json --exclude=/version.json --chmod=D755,F644 "$stage/" "$live/"
rsync -a "${dry[@]}" --chmod=F644 "$stage/files.json" "$live/files.json"
rsync -a "${dry[@]}" --chmod=F644 "$stage/version.json" "$live/version.json"
echo "release $release (build $build) is live in $live"
