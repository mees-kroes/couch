#!/usr/bin/env bash
set -euo pipefail

# Runs inside the --network none container.
# Mounts: /src (read-only app files), /certs (author key/pass), /out (couch.wgt output).

umask 077

CERTGEN=/opt/tizen/certificate-generator
DEV_CA="${CERTGEN}/certificates/developer/tizen-developer-ca.cer"
DEV_CA_KEY="${CERTGEN}/certificates/developer/tizen-developer-ca-privatekey.pem"
DEV_CONF="${CERTGEN}/certificates/developer/conf.ini"
DIST_P12="${CERTGEN}/certificates/distributor/sdk-public/tizen-distributor-signer.p12"
DIST_CA="${CERTGEN}/certificates/distributor/sdk-public/tizen-distributor-ca.cer"

AUTHOR_P12=/certs/author.p12
AUTHOR_PASS=/certs/author.pass
WORKDIR="$(mktemp -d /tmp/couch-build.XXXXXX)"
trap 'rm -rf "$WORKDIR"' EXIT

# 1. Create author certificate once if missing.
if [[ ! -f "$AUTHOR_P12" && ! -f "$AUTHOR_PASS" ]]; then
  echo "Creating Tizen author certificate (first build only)..."
  openssl rand -hex 24 > "$AUTHOR_PASS"
  chmod 600 "$AUTHOR_PASS"

  sed -n 's/^PASSWD_OF_ISSUER_FOR_DEV=//p' "$DEV_CONF" | tr -d '\r\n' > "$WORKDIR/ca.pass"

  openssl req -newkey rsa:2048 -nodes \
    -keyout "$WORKDIR/author.key" \
    -out "$WORKDIR/author.csr" \
    -subj "/CN=Couch" 2>/dev/null

  cat > "$WORKDIR/author.ext" <<'EOF'
basicConstraints = critical, CA:FALSE
keyUsage = digitalSignature
extendedKeyUsage = codeSigning
EOF

  openssl x509 -req \
    -in "$WORKDIR/author.csr" \
    -CA "$DEV_CA" \
    -CAkey "$DEV_CA_KEY" \
    -passin "file:${WORKDIR}/ca.pass" \
    -CAcreateserial -CAserial "$WORKDIR/ca.srl" \
    -out "$WORKDIR/author.crt" \
    -days 3650 -sha256 \
    -extfile "$WORKDIR/author.ext" 2>/dev/null

  openssl pkcs12 -export \
    -in "$WORKDIR/author.crt" \
    -inkey "$WORKDIR/author.key" \
    -certfile "$DEV_CA" \
    -name couch-author \
    -out "$WORKDIR/author.p12" \
    -passout "file:${AUTHOR_PASS}"

  mv "$WORKDIR/author.p12" "$AUTHOR_P12"
  chmod 600 "$AUTHOR_P12" "$AUTHOR_PASS"
  rm -f "$WORKDIR/author.key" "$WORKDIR/author.csr" "$WORKDIR/author.crt" "$WORKDIR/ca.pass" "$WORKDIR/ca.srl"
elif [[ ! -f "$AUTHOR_P12" || ! -f "$AUTHOR_PASS" ]]; then
  echo "Error: incomplete author certificate state in /certs (need both author.p12 and author.pass)." >&2
  exit 1
else
  chmod 600 "$AUTHOR_P12" "$AUTHOR_PASS" 2>/dev/null || true
fi

# 2. Stage only the web app files that belong in the .wgt package.
STAGE="${WORKDIR}/stage"
mkdir -p "${STAGE}/fonts"
cp /src/config.xml /src/icon.png /src/index.html /src/loader.js "${STAGE}/"
cp /src/fonts/figtree-latin-400-normal.woff2 \
   /src/fonts/figtree-latin-600-normal.woff2 \
   /src/fonts/OFL.txt \
   "${STAGE}/fonts/"

# 3. Sign and zip into /out/couch.wgt.
CP="/opt/tizen/lib:$(find /opt/tizen/lib-ncli -name '*.jar' | tr '\n' ':')"
java \
  -Dlog4j.configurationFile=file:///opt/tizen/log4j2.xml \
  -cp "$CP" \
  CouchSigner \
  "$STAGE" \
  "$AUTHOR_P12" \
  "$AUTHOR_PASS" \
  "$DEV_CA" \
  "$DIST_P12" \
  "$DIST_CA" \
  /out/couch.wgt
