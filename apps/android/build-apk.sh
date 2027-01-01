#!/usr/bin/env bash
# Builds Couch for Android inside a pinned Docker container limited to 3 GB memory and at most 3 CPUs.
#
# Optional build settings (none are built into the source):
#   COUCH_APP_ID           - Android applicationId (default: org.couch.shell)
#   COUCH_DEFAULT_SERVER   - Full https:// server URL (or http:// for a home address) opened on first launch (default: empty)
#   COUCH_VERSION_CODE     - Positive integer versionCode (default: 1)
#   COUCH_VERSION_NAME     - Version name string (default: 0.<versionCode>)
#   COUCH_KEYSTORE / COUCH_KEYSTORE_PASSWORD / COUCH_KEY_ALIAS [/ COUCH_KEY_PASSWORD]
#       mounts the keystore read-only at runtime (never in a Docker layer, log, or output),
#       and builds a minified, non-debuggable signed release APK ->
#       app/build/outputs/apk/release/app-release.apk
#   Without signing env vars: builds debug APK -> app/build/outputs/apk/debug/app-debug.apk
set -euo pipefail

ANDROID_DIR="$(cd "$(dirname "$0")" && pwd)"
IMAGE_TAG="couch-android-builder:jdk17-sdk35-gradle8.10.2"

if ! docker image inspect "${IMAGE_TAG}" >/dev/null 2>&1; then
  echo "1/2 Building pinned Android SDK container (${IMAGE_TAG})..."
  docker build \
    --progress=plain \
    -t "${IMAGE_TAG}" \
    -f "${ANDROID_DIR}/Dockerfile" \
    "${ANDROID_DIR}"
fi

# At most 3 CPUs. Docker refuses more than the machine has.
CPUS="$(docker info --format '{{.NCPU}}')"
[ "${CPUS}" -le 3 ] || CPUS=3

DOCKER_ARGS=(
  --rm
  --memory=3g
  --cpus="${CPUS}"
  -u "$(id -u):$(id -g)"
  -e HOME=/tmp/home
  -e ANDROID_USER_HOME=/tmp/android-home
  -e GRADLE_OPTS=-Duser.home=/tmp/home
  -v "${ANDROID_DIR}:/work"
  -w /work
)

if [ -n "${COUCH_GRADLE_CACHE_VOL:-}" ]; then
  DOCKER_ARGS+=(-e GRADLE_USER_HOME=/gradle-cache -v "${COUCH_GRADLE_CACHE_VOL}:/gradle-cache")
else
  DOCKER_ARGS+=(-e GRADLE_USER_HOME=/tmp/gradle-home)
fi

if [ -n "${COUCH_APP_ID:-}" ]; then
  DOCKER_ARGS+=(-e "COUCH_APP_ID=${COUCH_APP_ID}")
fi
if [ -n "${COUCH_DEFAULT_SERVER:-}" ]; then
  DOCKER_ARGS+=(-e "COUCH_DEFAULT_SERVER=${COUCH_DEFAULT_SERVER}")
fi
if [ -n "${COUCH_VERSION_CODE:-}" ]; then
  DOCKER_ARGS+=(-e "COUCH_VERSION_CODE=${COUCH_VERSION_CODE}")
fi
if [ -n "${COUCH_VERSION_NAME:-}" ]; then
  DOCKER_ARGS+=(-e "COUCH_VERSION_NAME=${COUCH_VERSION_NAME}")
fi

GRADLE_EXTRA=""
if [ "${COUCH_OFFLINE:-0}" = "1" ]; then
  DOCKER_ARGS+=(--network=none)
  GRADLE_EXTRA="--offline"
fi

if [ -n "${COUCH_KEYSTORE:-}" ] || [ -n "${COUCH_KEYSTORE_PASSWORD:-}" ] || [ -n "${COUCH_KEY_ALIAS:-}" ]; then
  if [ -z "${COUCH_KEYSTORE:-}" ] || [ -z "${COUCH_KEYSTORE_PASSWORD:-}" ] || [ -z "${COUCH_KEY_ALIAS:-}" ]; then
    echo "Error: COUCH_KEYSTORE, COUCH_KEYSTORE_PASSWORD, and COUCH_KEY_ALIAS must all be set for a release build." >&2
    exit 1
  fi
  if [ ! -f "${COUCH_KEYSTORE}" ]; then
    echo "Error: COUCH_KEYSTORE file does not exist." >&2
    exit 1
  fi
  KEYSTORE_REAL="$(readlink -f "${COUCH_KEYSTORE}")"
  # Mount keystore strictly read-only at runtime; never echo passwords or key aliases.
  DOCKER_ARGS+=(
    -v "${KEYSTORE_REAL}:/run/secrets/couch.keystore:ro"
    -e COUCH_KEYSTORE=/run/secrets/couch.keystore
    -e COUCH_KEYSTORE_PASSWORD
    -e COUCH_KEY_ALIAS
  )
  if [ -n "${COUCH_KEY_PASSWORD:-}" ]; then
    DOCKER_ARGS+=(-e COUCH_KEY_PASSWORD)
  fi
  TASK="assembleRelease"
  APK="${ANDROID_DIR}/app/build/outputs/apk/release/app-release.apk"
  echo "2/2 Compiling signed release APK (container limited to 3 GB RAM, CPUs: ${CPUS})..."
else
  TASK="assembleDebug"
  APK="${ANDROID_DIR}/app/build/outputs/apk/debug/app-debug.apk"
  echo "2/2 Compiling debug APK (container limited to 3 GB RAM, CPUs: ${CPUS})..."
fi

docker run "${DOCKER_ARGS[@]}" "${IMAGE_TAG}" \
  bash -c "mkdir -p /tmp/home /tmp/android-home /tmp/gradle-home && gradle ${TASK} ${GRADLE_EXTRA} --no-daemon --console=plain -Duser.home=/tmp/home"

if [ -f "${APK}" ]; then
  ls -lh "${APK}"
else
  echo "Error: expected APK not found at ${APK}" >&2
  exit 1
fi
