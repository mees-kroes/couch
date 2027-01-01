#!/usr/bin/env bash
# Runs plain JVM unit tests offline inside the pinned Android Docker image (no emulator, <= 3 GB RAM).
# Requires a compiled debug build (app/build/tmp/kotlin-classes/debug).
#
# Optional args to also test UpdateVerifier against real APKs:
#   ./android/scripts/run-tests.sh [v1.apk v2.apk android.json wrong-key-v2.apk wrong-pkg.apk]
set -euo pipefail

ANDROID_DIR="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE_TAG="couch-android-builder:jdk17-sdk35-gradle8.10.2"

if [ ! -d "${ANDROID_DIR}/app/build/tmp/kotlin-classes/debug" ]; then
  echo "Error: compiled Kotlin classes not found. Run ./android/build-apk.sh first." >&2
  exit 1
fi

# At most 3 CPUs. Docker refuses more than the machine has.
CPUS="$(docker info --format '{{.NCPU}}')"
[ "${CPUS}" -le 3 ] || CPUS=3

DOCKER_ARGS=(
  --rm
  --network=none
  --memory=3g
  --cpus="${CPUS}"
  -u "$(id -u):$(id -g)"
  -v "${ANDROID_DIR}:/work:ro"
)

if [ -n "${COUCH_GRADLE_CACHE_VOL:-}" ]; then
  DOCKER_ARGS+=(-v "${COUCH_GRADLE_CACHE_VOL}:/gradle-cache:ro")
fi

APP_ARGS=()
if [ "$#" -eq 5 ]; then
  for idx in 1 2 3 4 5; do
    src="$(readlink -f "${!idx}")"
    DOCKER_ARGS+=(-v "${src}:/fixtures/arg${idx}:ro")
    APP_ARGS+=("/fixtures/arg${idx}")
  done
elif [ "$#" -ne 0 ]; then
  echo "Usage: $0 [v1.apk v2.apk android.json wrong-key-v2.apk wrong-pkg.apk]" >&2
  exit 1
fi

docker run "${DOCKER_ARGS[@]}" "${IMAGE_TAG}" bash -euo pipefail -c '
  mkdir -p /tmp/testsrc/org/json /tmp/testcls
  cat > /tmp/testsrc/org/json/JSONObject.java << "EOF"
package org.json;
import groovy.json.JsonOutput;
import groovy.json.JsonSlurper;
import java.util.LinkedHashMap;
import java.util.Map;

public class JSONObject {
    private final Map<String, Object> map;
    public JSONObject() { this.map = new LinkedHashMap<>(); }
    @SuppressWarnings("unchecked")
    public JSONObject(String text) {
        Object parsed = new JsonSlurper().parseText(text);
        if (!(parsed instanceof Map)) throw new RuntimeException("Expected JSON object");
        this.map = new LinkedHashMap<>((Map<String, Object>) parsed);
    }
    public long optLong(String key, long fallback) {
        Object v = map.get(key);
        return (v instanceof Number) ? ((Number) v).longValue() : fallback;
    }
    public String optString(String key, String fallback) {
        Object v = map.get(key);
        return (v == null) ? fallback : String.valueOf(v);
    }
    public JSONObject put(String key, Object value) {
        map.put(key, value);
        return this;
    }
    @Override public String toString() { return JsonOutput.toJson(map); }
}
EOF
  # Without COUCH_GRADLE_CACHE_VOL there is no /gradle-cache: Gradle brings a copy of this library itself.
  KOTLIN_STDLIB=$({ find /gradle-cache /opt/gradle -name "kotlin-stdlib-2.*.jar" -o -name "kotlin-stdlib-1.*.jar" 2>/dev/null || true; } | head -n 1)
  GROOVY_JAR=$(find /opt/gradle/gradle-8.10.2/lib -name "groovy-3.*.jar" | head -n 1)
  GROOVY_JSON=/opt/gradle/gradle-8.10.2/lib/groovy-json-3.0.22.jar
  APKSIG=/opt/android-sdk/build-tools/35.0.0/lib/apksigner.jar
  ANDROID_JAR=/opt/android-sdk/platforms/android-35/android.jar
  APP_CLASSES=/work/app/build/tmp/kotlin-classes/debug

  javac -cp "$GROOVY_JAR:$GROOVY_JSON:$APKSIG:$KOTLIN_STDLIB:$APP_CLASSES:$ANDROID_JAR" \
    -d /tmp/testcls \
    /tmp/testsrc/org/json/JSONObject.java \
    /work/app/src/test/java/org/couch/shell/ShellUnitTests.java

  java -cp "/tmp/testcls:$GROOVY_JAR:$GROOVY_JSON:$APKSIG:$KOTLIN_STDLIB:$APP_CLASSES:$ANDROID_JAR" \
    org.couch.shell.ShellUnitTests "$@"
' -- "${APP_ARGS[@]}"
