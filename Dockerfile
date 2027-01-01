# syntax=docker/dockerfile:1

# --- Service build stage (pinned toolchain from service/rust-toolchain.toml) ---
# It always runs on the processor of this machine. For the other kind (an arm64 image made on an amd64 machine) it uses
# that kind's own compiler: pretending to be that processor would take hours.
FROM --platform=$BUILDPLATFORM docker.io/library/rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS service-builder

ARG BUILDARCH
ARG TARGETARCH
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) rust=x86_64-unknown-linux-gnu; gcc=x86_64-linux-gnu-gcc; packages="gcc-x86-64-linux-gnu libc6-dev-amd64-cross" ;; \
      arm64) rust=aarch64-unknown-linux-gnu; gcc=aarch64-linux-gnu-gcc; packages="gcc-aarch64-linux-gnu libc6-dev-arm64-cross" ;; \
      *) echo "Couch is made for amd64 and arm64, not for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    printf '[build]\ntarget = "%s"\n' "$rust" > "$CARGO_HOME/config.toml"; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
      apt-get update; \
      apt-get install -y --no-install-recommends $packages; \
      rm -rf /var/lib/apt/lists/*; \
      rustup target add "$rust"; \
      printf '[target.%s]\nlinker = "%s"\n' "$rust" "$gcc" >> "$CARGO_HOME/config.toml"; \
    fi

WORKDIR /src
COPY service/ ./
RUN cargo build --release --locked --bin couch && install -D target/*/release/couch /out/couch

# --- Target: service ---
FROM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS service

RUN apt-get update && \
    apt-get install -y --no-install-recommends tzdata && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 1000 couch && \
    useradd --uid 1000 --gid 1000 --system --home-dir /nonexistent --no-create-home --shell /usr/sbin/nologin couch && \
    install -d -o couch -g couch -m 0700 /var/lib/couch /run/couch-pictures && \
    install -d -o root -g root -m 0555 /srv/health /usr/local/lib/couch && \
    printf '{"ok":true}\n' > /srv/health/ok.json && \
    chmod 0444 /srv/health/ok.json

COPY --from=service-builder /out/couch /usr/local/bin/couch
# The licences of the libraries inside the program travel along with it.
COPY --from=service-builder --chmod=0444 /src/THIRD_PARTY.txt /usr/share/doc/couch/THIRD_PARTY.txt
COPY --chmod=0555 docker/parse-address.sh /usr/local/lib/couch/parse-address.sh
COPY --chmod=0555 docker/service-entrypoint.sh /usr/local/bin/couch-entrypoint

ENV COUCH_LISTEN=127.0.0.1:4185 \
    COUCH_STATE_DIR=/var/lib/couch \
    COUCH_SITE_DIR=/srv/health \
    COUCH_CLIENT_IP_HEADER=x-real-ip \
    MALLOC_ARENA_MAX=2 \
    MALLOC_MMAP_THRESHOLD_=262144 \
    MALLOC_TRIM_THRESHOLD_=262144

USER couch:couch
WORKDIR /var/lib/couch

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD timeout 5 bash -c 'addr="${COUCH_LISTEN:-127.0.0.1:4185}"; host="${addr%:*}"; port="${addr##*:}"; host="${host#[}"; host="${host%]}"; exec 3<>"/dev/tcp/${host}/${port}" && printf "GET /ok.json HTTP/1.1\r\nHost: %s\r\nConnection: close\r\n\r\n" "$addr" >&3 && IFS= read -r line <&3 && case "$line" in *" 200 "*) exit 0 ;; *) exit 1 ;; esac'

ENTRYPOINT ["/usr/local/bin/couch-entrypoint"]

# --- Target: pictures (optional: small pictures of the film while somebody skips through it) ---
# ffmpeg looks at pieces of films here, so it stands apart from everything that has a secret or a way out.
# ffmpeg comes first, so that a new Couch only changes the small layers above it.
FROM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS pictures

RUN apt-get update && \
    apt-get install -y --no-install-recommends ffmpeg && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 1000 couch && \
    useradd --uid 1000 --gid 1000 --system --home-dir /nonexistent --no-create-home --shell /usr/sbin/nologin couch && \
    install -d -o couch -g couch -m 0700 /run/couch-pictures

COPY --from=service-builder /out/couch /usr/local/bin/couch
COPY --from=service-builder --chmod=0444 /src/THIRD_PARTY.txt /usr/share/doc/couch/THIRD_PARTY.txt

USER couch:couch
WORKDIR /

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD test -S /run/couch-pictures/pictures.sock

ENTRYPOINT ["/usr/local/bin/couch", "scenes", "/run/couch-pictures/pictures.sock"]

# --- Web build stage (stamps files.json/version.json and builds t56/ for old TVs) ---
FROM --platform=$BUILDPLATFORM docker.io/library/node:22.24.0-trixie-slim@sha256:45721e27b64d8e502e2f73c1662ecc4ec1e21da6c750402cbff7b508b4e42298 AS web-builder

WORKDIR /build

COPY apps/compat/package.json apps/compat/package-lock.json ./compat/
RUN cd compat && npm ci --ignore-scripts --no-audit --no-fund

COPY apps/compat/build.mjs apps/compat/tizen-runtime.js ./compat/
COPY apps/compat/polyfills ./compat/polyfills
COPY web/scripts/stamp.mjs ./scripts/stamp.mjs
COPY web/site ./site

# Stateless monotonic release number: Unix epoch seconds (override via --build-arg COUCH_RELEASE=<n>).
ARG COUCH_RELEASE=""
RUN set -eu; \
    rm -rf /stage; \
    cp -a /build/site /stage; \
    rm -rf /stage/art /stage/data; \
    release="${COUCH_RELEASE:-$(date -u +%s)}"; \
    case "$release" in ''|*[!0-9]*) echo "COUCH_RELEASE must be a positive integer" >&2; exit 1 ;; esac; \
    if [ "$release" -lt 1 ]; then echo "COUCH_RELEASE must be >= 1" >&2; exit 1; fi; \
    prev=$((release - 1)); \
    printf '{"release":%s,"build":""}\n' "$prev" > /tmp/last-version.json; \
    node /build/scripts/stamp.mjs /stage /tmp/last-version.json; \
    rm -f /tmp/last-version.json; \
    node /build/compat/build.mjs --no-sample --site /stage --out /stage/t56; \
    chmod -R a+rX /stage

# --- Target: web ---
FROM docker.io/library/caddy:2.11.9-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0 AS web

RUN mkdir -p /usr/local/lib/couch /srv/couch
COPY --from=web-builder /stage /srv/couch
COPY --chmod=0555 docker/parse-address.sh /usr/local/lib/couch/parse-address.sh
COPY --chmod=0555 docker/web-entrypoint.sh /usr/local/bin/couch-web-entrypoint

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD nc -z 127.0.0.1 80

ENTRYPOINT ["/usr/local/bin/couch-web-entrypoint"]
