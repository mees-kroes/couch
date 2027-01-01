#!/usr/bin/env bash
# Publishes a built Android APK into <out-dir>/app/:
#   1. <out-dir>/app/couch-<version_code>.apk  (atomic rename; older couch-*.apk files stay)
#   2. <out-dir>/app/couch.apk                 (always the newest copy, atomic rename)
#   3. <out-dir>/tv.apk                        (a link to the newest copy: short enough to type with a remote)
#   4. <out-dir>/app/index.html, page.css/.js  (from web-app/, atomic rename)
#   5. <out-dir>/app/android.json              (written LAST via atomic rename)
#
# Usage:
#   ./android/scripts/write-manifest.sh <apk-path> [out-root-dir]
#
# Reads version_code and version_name out of the APK itself (apk-version.py). COUCH_VERSION_CODE and
# COUCH_VERSION_NAME go before what the APK says. Needs Python 3, and no Docker: an APK from somewhere else works too.
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 <apk-path> [out-root-dir]" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
DOWNLOAD_PAGE_SRC="${REPO_ROOT}/web-app/index.html"

if [ ! -f "$1" ]; then
  echo "Error: APK not found: $1" >&2
  exit 1
fi
APK_SRC="$(readlink -f "$1")"
if [ ! -f "${DOWNLOAD_PAGE_SRC}" ]; then
  echo "Error: download page not found: ${DOWNLOAD_PAGE_SRC}" >&2
  exit 1
fi

OUT_ROOT="${2:-$(dirname "${APK_SRC}")}"
APP_DIR="${OUT_ROOT}/app"

VERSION_CODE="${COUCH_VERSION_CODE:-}"
VERSION_NAME="${COUCH_VERSION_NAME:-}"
if [ -z "${VERSION_CODE}" ] || [ -z "${VERSION_NAME}" ]; then
  FOUND="$(python3 -I "${SCRIPT_DIR}/apk-version.py" "${APK_SRC}")"
  VERSION_CODE="${VERSION_CODE:-${FOUND%% *}}"
  VERSION_NAME="${VERSION_NAME:-${FOUND#* }}"
fi
if ! [[ "${VERSION_CODE}" =~ ^[1-9][0-9]*$ ]]; then
  echo "Error: the version code has to be a whole number from 1 up (got '${VERSION_CODE}')." >&2
  exit 1
fi

mkdir -p "${APP_DIR}"
chmod 755 "${APP_DIR}" # the web server runs as somebody else
PID="$$"

# 1. Versioned APK (older couch-*.apk files are left untouched)
FILE_NAME="couch-${VERSION_CODE}.apk"
APK_DEST="${APP_DIR}/${FILE_NAME}"
if [ "${APK_SRC}" != "$(readlink -f "${APK_DEST}" 2>/dev/null || printf '%s' "${APK_DEST}")" ]; then
  APK_TMP="${APP_DIR}/.${FILE_NAME}.tmp.${PID}"
  cp "${APK_SRC}" "${APK_TMP}"
  chmod 644 "${APK_TMP}"
  mv -f "${APK_TMP}" "${APK_DEST}"
fi

# 2. Always-latest couch.apk via temporary file + atomic rename
LATEST_DEST="${APP_DIR}/couch.apk"
LATEST_TMP="${APP_DIR}/.couch.apk.tmp.${PID}"
cp "${APK_DEST}" "${LATEST_TMP}"
chmod 644 "${LATEST_TMP}"
mv -f "${LATEST_TMP}" "${LATEST_DEST}"

# 3. A short address for a TV, where the address is typed with a remote. It always points at the newest copy.
ln -sfn app/couch.apk "${OUT_ROOT}/tv.apk"

# 4. Download page via temporary files + atomic rename. The page itself comes last.
for NAME in page.css page.js index.html; do
  PAGE_TMP="${APP_DIR}/.${NAME}.tmp.${PID}"
  cp "${REPO_ROOT}/web-app/${NAME}" "${PAGE_TMP}"
  chmod 644 "${PAGE_TMP}"
  mv -f "${PAGE_TMP}" "${APP_DIR}/${NAME}"
done

# 5. Manifest android.json written LAST via temporary file + atomic rename
SIZE="$(stat -c %s "${APK_DEST}")"
SHA256="$(sha256sum "${APK_DEST}" | awk '{print $1}')"
MANIFEST="${APP_DIR}/android.json"
MANIFEST_TMP="${APP_DIR}/.android.json.tmp.${PID}"

python3 -c '
import json, sys
out = {
    "version_code": int(sys.argv[1]),
    "version_name": sys.argv[2],
    "file": sys.argv[3],
    "size": int(sys.argv[4]),
    "sha256": sys.argv[5],
}
with open(sys.argv[6], "w", encoding="utf-8") as f:
    json.dump(out, f, separators=(", ", ": "))
    f.write("\n")
' "${VERSION_CODE}" "${VERSION_NAME}" "${FILE_NAME}" "${SIZE}" "${SHA256}" "${MANIFEST_TMP}"

chmod 644 "${MANIFEST_TMP}"
mv -f "${MANIFEST_TMP}" "${MANIFEST}"

echo "Wrote ${APK_DEST} (${SIZE} bytes)"
echo "Wrote ${LATEST_DEST}"
echo "Wrote ${OUT_ROOT}/tv.apk and ${APP_DIR}/index.html"
echo "Wrote ${MANIFEST}"
cat "${MANIFEST}"
