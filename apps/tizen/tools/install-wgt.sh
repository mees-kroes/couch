#!/usr/bin/env bash
set -euo pipefail

# Runs inside couch-tizen-tools:1 container (--network host, only /work/couch.wgt mounted ro).

if [[ $# -ne 2 ]]; then
  echo "Usage: install-wgt.sh <address:port> <app_id>" >&2
  exit 2
fi

TARGET="$1"
APP_ID="$2"
WGT_LOCAL="/work/couch.wgt"

export HOME=/tmp/sdb-home
mkdir -p "$HOME"

cleanup() {
  sdb disconnect "$TARGET" >/dev/null 2>&1 || true
  sdb kill-server >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "==> Connecting to ${TARGET}..."
CONNECT_OUT="$(sdb connect "$TARGET" 2>&1)"
printf '%s\n' "$CONNECT_OUT"
if printf '%s\n' "$CONNECT_OUT" | grep -qiE 'failed|error|unable|refused|cannot'; then
  echo "Error: failed to connect to ${TARGET}" >&2
  exit 1
fi

STATE="$(sdb -s "$TARGET" get-state 2>&1 | tr -d '\r' || true)"
if [[ "$STATE" != "device" ]]; then
  echo "Error: target ${TARGET} is not in 'device' state (got: ${STATE})" >&2
  exit 1
fi

echo "==> Reading TV model and version..."
DEV_LINE="$(sdb devices 2>&1 | tr -d '\r' | awk -v t="$TARGET" '$1 == t {print; exit}' || true)"
CAP_OUT="$(sdb -s "$TARGET" capability 2>&1 | tr -d '\r' || true)"

cap_val() {
  printf '%s\n' "$CAP_OUT" | awk -F: -v k="$1" '$1 == k {sub(/^[^:]*:/, ""); print; exit}'
}

MODEL="$(cap_val model_name)"
[[ -n "$MODEL" ]] || MODEL="$(cap_val device_name)"
[[ -n "$MODEL" ]] || MODEL="$(printf '%s\n' "$DEV_LINE" | awk '{print $3}')"
[[ -n "$MODEL" ]] || MODEL="unknown"

PLATFORM_VER="$(cap_val platform_version)"
PRODUCT_VER="$(cap_val product_version)"
VERSION="${PLATFORM_VER:-${PRODUCT_VER:-unknown}}"
if [[ -n "$PLATFORM_VER" && -n "$PRODUCT_VER" && "$PLATFORM_VER" != "$PRODUCT_VER" ]]; then
  VERSION="${PLATFORM_VER} (product ${PRODUCT_VER})"
fi

TOOLPATH="$(cap_val sdk_toolpath)"
[[ -n "$TOOLPATH" ]] || TOOLPATH="/home/owner/share/tmp/sdk_tools"
TOOLPATH="${TOOLPATH%/}"
REMOTE_WGT="${TOOLPATH}/tmp/couch.wgt"

echo "TV model: ${MODEL}"
echo "TV Tizen version: ${VERSION}"
echo "Remote staging path: ${REMOTE_WGT}"

echo "==> Pushing package to TV..."
sdb -s "$TARGET" push "$WGT_LOCAL" "$REMOTE_WGT"

echo "==> Installing ${APP_ID} on TV..."
INSTALL_OUT="$(sdb -s "$TARGET" shell 0 vd_appinstall "$APP_ID" "$REMOTE_WGT" 2>&1)"
echo "--- TV install answer (full) ---"
printf '%s\n' "$INSTALL_OUT"
echo "--- end TV install answer ---"

if printf '%s\n' "$INSTALL_OUT" | grep -qiE 'key\[error\]|val\[fail\]|install failed|error:'; then
  echo "Error: TV rejected package installation." >&2
  exit 1
fi
if ! printf '%s\n' "$INSTALL_OUT" | grep -qiE 'val\[ok\]|successfully installed'; then
  echo "Error: TV did not confirm install success (missing val[ok])." >&2
  exit 1
fi

echo "==> Starting ${APP_ID} on TV..."
LAUNCH_OUT="$(sdb -s "$TARGET" shell 0 was_execute "$APP_ID" 2>&1)"
if printf '%s\n' "$LAUNCH_OUT" | grep -qiE 'unknown command|invalid command|not found|not supported'; then
  echo "TV does not support was_execute; trying execute..."
  LAUNCH_OUT="$(sdb -s "$TARGET" shell 0 execute "$APP_ID" 2>&1)"
fi
echo "--- TV launch answer (full) ---"
printf '%s\n' "$LAUNCH_OUT"
echo "--- end TV launch answer ---"

if printf '%s\n' "$LAUNCH_OUT" | grep -qiE 'fail|error:|not found|cannot'; then
  echo "Error: TV reported failure starting ${APP_ID}." >&2
  exit 1
fi

echo "Done: ${APP_ID} installed and started on ${TARGET} (${MODEL}, Tizen ${VERSION})."
