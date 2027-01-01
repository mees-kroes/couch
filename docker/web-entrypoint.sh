#!/bin/sh
# Writes the Caddyfile that fits the settings in .env, then starts Caddy. docker/test.sh checks what comes out.
set -eu

if [ "$#" -gt 0 ]; then
  exec "$@"
fi

. /usr/local/lib/couch/parse-address.sh
parse_couch_address "${COUCH_ADDRESS:-}"

CADDYFILE="${COUCH_CADDYFILE:-/tmp/Caddyfile}"
UPSTREAM="${COUCH_UPSTREAM:-127.0.0.1:4185}"

# Where video may come from: anywhere, or only from the hosts in COUCH_STREAM_HOSTS (the service refuses the others too).
stream_sources() { # <scheme>
  if [ -z "${COUCH_STREAM_HOSTS:-}" ]; then
    printf ' %s:' "$1"
    return
  fi
  for host in $(printf '%s' "$COUCH_STREAM_HOSTS" | tr ',[:upper:]' ' [:lower:]'); do
    printf ' %s://%s:*' "$1" "${host%.}"
  done
}
case "${COUCH_STREAM_HOSTS:-}" in
  *[!A-Za-z0-9.,\ -]*)
    echo "COUCH_STREAM_HOSTS takes host names with commas between them, such as proxy.example.org" >&2
    exit 1
    ;;
esac

# With a proxy of your own in front, that proxy has the certificate and tells who the visitor is. Only the
# addresses in TRUSTED are believed, because every visitor can write such a header.
case "$(printf '%s' "${COUCH_BEHIND_PROXY:-}" | tr '[:upper:]' '[:lower:]')" in
  ""|no|off|false|0) TRUSTED="" ;;
  yes|on|true|1) TRUSTED="private_ranges" ;;
  *[!0-9a-f.:/,\ ]*)
    echo "COUCH_BEHIND_PROXY takes yes, or the address of your proxy, such as 172.20.0.5 or 172.20.0.0/16 (commas between more than one)" >&2
    exit 1
    ;;
  *) TRUSTED="$(printf '%s' "$COUCH_BEHIND_PROXY" | tr ',' ' ' | tr -s ' ')" ;;
esac

if [ "$COUCH_MODE" = "https" ]; then
  STREAM_SRC="$(stream_sources https)"
  # A device that was here once never asks for this name without a certificate again.
  STAY_SAFE="max-age=31536000"
else
  STREAM_SRC="$(stream_sources https)$(stream_sources http)"
  STAY_SAFE=""
  if [ "$COUCH_AT_HOME" = "no" ] && [ -z "$TRUSTED" ]; then
    echo "WARNING: ${COUCH_HOST} looks like an address on the internet, and COUCH_ADDRESS asks for plain http. Others can then read the household code and what everybody watches. Use a domain without http:// in front, and Couch gets a certificate by itself." >&2
  fi
fi

# Firefox does not read the playlist of a live channel itself, so there the page reads it. It may do that at the
# hosts in COUCH_STREAM_HOSTS and nowhere else: without them the page only ever talks to Couch.
CONNECT_SRC="connect-src 'self'"
if [ -n "${COUCH_STREAM_HOSTS:-}" ]; then
  CONNECT_SRC="${CONNECT_SRC}${STREAM_SRC}"
fi

case "${COUCH_HOSTS:-}" in
  *[!A-Za-z0-9.,:\ -]*)
    echo "COUCH_HOSTS takes host names with commas between them, such as nas.local:8080" >&2
    exit 1
    ;;
esac
if [ "$COUCH_MODE" = "https" ] && [ -z "$TRUSTED" ]; then
  OWN_CERTIFICATE=yes
  SITE_ADDR="https://${COUCH_HOST}"
else
  OWN_CERTIFICATE=no
  SITE_ADDR="http://${COUCH_HOST}:80"
fi
# The other names of this machine. A name at home gets no certificate, also next to a domain that has one:
# that is how an old TV that does not trust the certificate can still get in.
for host in $(printf '%s' "${COUCH_HOSTS:-}" | tr ',[:upper:]' ' [:lower:]'); do
  host="${host%%:*}"
  if [ "$OWN_CERTIFICATE" = "yes" ] && ! is_at_home "$host"; then
    SITE_ADDR="$SITE_ADDR, https://$host"
  else
    SITE_ADDR="$SITE_ADDR, http://$host:80"
  fi
done

CSP="default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; ${CONNECT_SRC}; media-src 'self' blob:${STREAM_SRC}; frame-src https://www.youtube-nocookie.com; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"

{
  printf '{\n'
  printf '\tadmin off\n'
  if [ "$OWN_CERTIFICATE" = "no" ]; then
    printf '\tauto_https off\n'
  fi
  if [ -n "$TRUSTED" ]; then
    printf '\tservers {\n'
    printf '\t\ttrusted_proxies static %s\n' "$TRUSTED"
    printf '\t\ttrusted_proxies_strict\n'
    printf '\t}\n'
  fi
  printf '}\n\n'
  printf '%s {\n' "$SITE_ADDR"
  printf '\theader {\n'
  printf '\t\tdefer\n'
  printf '\t\t-Server\n'
  printf '\t\tContent-Security-Policy "%s"\n' "$CSP"
  printf '\t\tReferrer-Policy "no-referrer"\n'
  printf '\t\tX-Content-Type-Options "nosniff"\n'
  printf '\t\tX-Frame-Options "DENY"\n'
  printf '\t\tX-Robots-Tag "noindex, nofollow"\n'
  if [ -n "$STAY_SAFE" ]; then
    printf '\t\tStrict-Transport-Security "%s"\n' "$STAY_SAFE"
  fi
  printf '\t}\n'
  printf '\tencode zstd gzip\n'
  printf '\t@service path /api/* /img/*\n'
  printf '\thandle @service {\n'
  printf '\t\trequest_body {\n'
  printf '\t\t\tmax_size 64KiB\n'
  printf '\t\t}\n'
  printf '\t\treverse_proxy %s {\n' "$UPSTREAM"
  # The address of whoever connects, or what a trusted proxy says it is. Never what the visitor says.
  printf '\t\t\theader_up X-Real-IP {client_ip}\n'
  printf '\t\t\ttransport http {\n'
  printf '\t\t\t\tkeepalive off\n'
  printf '\t\t\t}\n'
  printf '\t\t}\n'
  printf '\t}\n'
  printf '\thandle {\n'
  printf '\t\theader Cache-Control "no-cache"\n'
  # The Samsung TV app opens from the TV itself and reads the words of its language here. These files hold nothing private.
  printf '\t\theader Access-Control-Allow-Origin "*"\n'
  # The short address for a TV, where it is typed with a remote.
  printf '\t\trewrite /tv.apk /app/couch.apk\n'
  printf '\t\troot * /srv/couch\n'
  printf '\t\tfile_server\n'
  printf '\t}\n'
  printf '}\n'
  # Somebody who opens another name or address of this machine would otherwise look at an empty page.
  if [ "$OWN_CERTIFICATE" = "no" ]; then
    if [ "$COUCH_MODE" = "https" ]; then
      hint="Open that address, and let your proxy pass on the name that was asked for (the Host header)."
    else
      hint="Open that address, or add this one to COUCH_HOSTS."
    fi
    printf '\nhttp://:80 {\n'
    printf '\theader -Server\n'
    printf '\trespond "This Couch answers at %s://%s. %s" 421\n' "$COUCH_MODE" "${COUCH_HOST}${COUCH_PORT:+:$COUCH_PORT}" "$hint"
    printf '}\n'
  fi
} > "$CADDYFILE"

exec caddy run --config "$CADDYFILE" --adapter caddyfile
