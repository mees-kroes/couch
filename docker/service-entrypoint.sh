#!/bin/sh
set -eu

if [ "$#" -gt 0 ]; then
  exec "$@"
fi

if [ -n "${COUCH_ADDRESS:-}" ]; then
  . /usr/local/lib/couch/parse-address.sh
  parse_couch_address "$COUCH_ADDRESS"
  if [ -n "${COUCH_HOSTS:-}" ]; then
    COUCH_HOSTS="${COUCH_DERIVED_HOSTS},${COUCH_HOSTS}"
  else
    COUCH_HOSTS="${COUCH_DERIVED_HOSTS}"
  fi
  export COUCH_HOSTS
fi

if [ -z "${COUCH_CLIENT_IP_HEADER:-}" ]; then
  COUCH_CLIENT_IP_HEADER="x-real-ip"
  export COUCH_CLIENT_IP_HEADER
fi

# Small pictures while skipping: only when the container that makes them runs too.
if [ -z "${COUCH_SCENES_SOCKET:-}" ]; then
  case ",$(printf '%s' "${COMPOSE_PROFILES:-}" | tr -d '[:space:]')," in
    *,pictures,* | *,\*,*)
      COUCH_SCENES_SOCKET=/run/couch-pictures/pictures.sock
      export COUCH_SCENES_SOCKET
      ;;
  esac
fi

exec /usr/local/bin/couch
