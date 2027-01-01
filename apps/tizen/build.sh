#!/usr/bin/env bash
set -euo pipefail

# Build a signed Samsung TV package (out/couch.wgt) inside Docker.
# Usage:
#   ./build.sh                            # the TV asks for the address on its first start
#   COUCH_DEFAULT_SERVER=https://couch.example.org ./build.sh   # for one household: it opens Couch at once
#   ./build.sh --rebuild                  # rebuild the tools container image

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IMAGE="couch-tizen-tools:1"
CERT_DIR="${COUCH_TIZEN_CERT_DIR:-${HOME}/.config/couch/tizen}"
OUT_DIR="${SCRIPT_DIR}/out"
REBUILD=0

for arg in "$@"; do
  case "$arg" in
    --rebuild) REBUILD=1 ;;
    -h|--help)
      echo "Usage: [COUCH_DEFAULT_SERVER=<url|empty>] $0 [--rebuild]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

# Step 1: Build tool image (the only step that uses the network; no host certs or home mounted).
if [[ "$REBUILD" -eq 1 ]] || ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "Building Tizen tools container (${IMAGE})..."
  docker build -t "$IMAGE" "${SCRIPT_DIR}/tools"
fi

# Step 2: Prepare cert folder (mode 700) and output folder.
mkdir -p "$(dirname "$CERT_DIR")"
mkdir -p -m 700 "$CERT_DIR"
chmod 700 "$CERT_DIR"
mkdir -p "$OUT_DIR"

ENV_ARGS=()
if [[ "${COUCH_DEFAULT_SERVER+x}" == "x" ]]; then
  ENV_ARGS+=(-e "COUCH_DEFAULT_SERVER_SET=1" -e "COUCH_DEFAULT_SERVER=${COUCH_DEFAULT_SERVER}")
fi

# Step 3: Sign and package with no network and no home folder mounted.
docker run --rm \
  --network none \
  --user "$(id -u):$(id -g)" \
  "${ENV_ARGS[@]}" \
  -v "${SCRIPT_DIR}:/src:ro" \
  -v "${CERT_DIR}:/certs" \
  -v "${OUT_DIR}:/out" \
  "$IMAGE" \
  /opt/tizen/bin/build-wgt.sh

chmod 600 "${CERT_DIR}/author.p12" "${CERT_DIR}/author.pass" 2>/dev/null || true

SIZE="$(wc -c < "${OUT_DIR}/couch.wgt" | tr -d ' ')"
echo "Built ${OUT_DIR}/couch.wgt (${SIZE} bytes)"
