#!/usr/bin/env bash
set -euo pipefail

# Install out/couch.wgt onto a Samsung TV reached at <address:port> (for example 127.0.0.1:<port> via tunnel).
# Usage:
#   ./install.sh <address:port>
#   ./install.sh --dry <address:port>
#   ./install.sh [--dry] [--wgt <path>] <address:port>

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IMAGE="couch-tizen-tools:1"
WGT_PATH="${SCRIPT_DIR}/out/couch.wgt"
DRY=0
TARGET=""

usage() {
  echo "Usage: $0 [--dry] [--wgt <path>] <address:port>" >&2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry)
      DRY=1
      shift
      ;;
    --wgt)
      if [[ $# -lt 2 ]]; then
        usage
        exit 2
      fi
      WGT_PATH="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "Unknown option: $1" >&2
      usage
      exit 2
      ;;
    *)
      if [[ -n "$TARGET" ]]; then
        echo "Unexpected extra argument: $1" >&2
        usage
        exit 2
      fi
      TARGET="$1"
      shift
      ;;
  esac
done

if [[ -z "$TARGET" ]]; then
  usage
  exit 2
fi

if [[ ! "$TARGET" =~ ^[^[:space:]:]+:([0-9]{1,5})$ ]]; then
  echo "Error: target must be <address:port> (for example 127.0.0.1:26101), got: ${TARGET}" >&2
  exit 2
fi
PORT="${BASH_REMATCH[1]}"
if (( PORT < 1 || PORT > 65535 )); then
  echo "Error: port out of range (1..65535): ${PORT}" >&2
  exit 2
fi

# Read app_id from the package's config.xml (or local config.xml in --dry if not built yet).
APP_ID="$(python3 - "$WGT_PATH" "${SCRIPT_DIR}/config.xml" <<'PY'
import os, sys, zipfile
from xml.etree import ElementTree as ET

wgt, fallback_cfg = sys.argv[1], sys.argv[2]
data = None
if os.path.isfile(wgt):
    with zipfile.ZipFile(wgt, "r") as zf:
        data = zf.read("config.xml")
elif os.path.isfile(fallback_cfg):
    with open(fallback_cfg, "rb") as fh:
        data = fh.read()
if not data:
    sys.exit("config.xml not found")
root = ET.fromstring(data)
el = root.find("{http://tizen.org/ns/widgets}application")
if el is None or not el.attrib.get("id"):
    sys.exit("tizen:application id missing in config.xml")
print(el.attrib["id"])
PY
)"

if [[ "$DRY" -eq 1 ]]; then
  echo "DRY RUN (no network, no container started):"
  echo "  Target:       ${TARGET}"
  if [[ -f "$WGT_PATH" ]]; then
    SIZE="$(wc -c < "$WGT_PATH" | tr -d ' ')"
    echo "  Package:      ${WGT_PATH} (${SIZE} bytes)"
  else
    echo "  Package:      ${WGT_PATH} (not built yet; run ./build.sh first)"
  fi
  echo "  App ID:       ${APP_ID}"
  echo "  Container:    docker run --rm --network host -v ${WGT_PATH}:/work/couch.wgt:ro ${IMAGE}"
  echo "  Steps:"
  echo "    1. sdb connect ${TARGET}"
  echo "    2. sdb -s ${TARGET} get-state && sdb -s ${TARGET} capability   # print TV model & Tizen version"
  echo "    3. sdb -s ${TARGET} push /work/couch.wgt <sdk_toolpath>/tmp/couch.wgt"
  echo "    4. sdb -s ${TARGET} shell 0 vd_appinstall ${APP_ID} <sdk_toolpath>/tmp/couch.wgt"
  echo "    5. sdb -s ${TARGET} shell 0 was_execute ${APP_ID}   (fallback: 0 execute ${APP_ID})"
  echo "    6. sdb disconnect ${TARGET} && sdb kill-server"
  exit 0
fi

if [[ ! -f "$WGT_PATH" ]]; then
  echo "Error: package not found: ${WGT_PATH} (run ./build.sh first)" >&2
  exit 1
fi

if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "Error: tools image ${IMAGE} not found (run ./build.sh first)" >&2
  exit 1
fi

WGT_ABS="$(cd "$(dirname "$WGT_PATH")" && pwd)/$(basename "$WGT_PATH")"

docker run --rm \
  --network host \
  --user "$(id -u):$(id -g)" \
  -v "${WGT_ABS}:/work/couch.wgt:ro" \
  "$IMAGE" \
  /opt/tizen/bin/install-wgt.sh "$TARGET" "$APP_ID"
