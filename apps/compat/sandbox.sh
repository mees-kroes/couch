#!/usr/bin/env bash
# Runs a command inside a bubblewrap (bwrap) sandbox where:
# - ONLY compat/ is writable (/work)
# - HOME is an empty tmpfs (/empty-home)
# - The Couch web app source directory is strictly read-only (/site)
# - Network is disabled unless --allow-net is passed (used only for npm install)
set -euo pipefail

COMPAT_DIR="$(cd "$(dirname "$0")" && pwd)"
ALLOW_NET=0
SITE_DIR="${COUCH_SITE_DIR:-$COMPAT_DIR/../../web/site}"

while [ $# -gt 0 ]; do
  case "$1" in
    --allow-net) ALLOW_NET=1; shift ;;
    --site) SITE_DIR="$2"; shift 2 ;;
    --) shift; break ;;
    *) break ;;
  esac
done

if [ $# -eq 0 ]; then
  echo "Usage: $0 [--allow-net] [--site PATH] -- <command> [args...]" >&2
  exit 2
fi

NODE_BIN="$(readlink -f "$(command -v node)")"
NODE_ROOT="$(dirname "$(dirname "$NODE_BIN")")"
SITE_REAL="$(readlink -f "$SITE_DIR")"

if [ ! -d "$SITE_REAL" ]; then
  echo "Error: site directory not found: $SITE_DIR" >&2
  exit 1
fi

BWRAP_ARGS=(
  --unshare-pid
  --die-with-parent
  --ro-bind /usr /usr
  --ro-bind /bin /bin
  --ro-bind /lib /lib
  --ro-bind /etc /etc
  --ro-bind "$NODE_ROOT" /opt/node
  --ro-bind "$SITE_REAL" /site
  --bind "$COMPAT_DIR" /work
  --tmpfs /tmp
  --tmpfs /empty-home
  --dev /dev
  --proc /proc
  --clearenv
  --setenv HOME /empty-home
  --setenv TMPDIR /tmp
  --setenv PATH /opt/node/bin:/usr/bin:/bin
  --setenv npm_config_cache /empty-home/.npm
  --setenv npm_config_update_notifier false
  --setenv npm_config_fund false
  --setenv npm_config_audit false
  --chdir /work
)

if [ -d /lib64 ]; then
  BWRAP_ARGS+=(--ro-bind /lib64 /lib64)
fi

if [ "$ALLOW_NET" -eq 0 ]; then
  BWRAP_ARGS+=(--unshare-net)
else
  # /etc/resolv.conf is often a symlink into /run; bind its real target path so the symlink resolves.
  if [ -e /etc/resolv.conf ]; then
    RESOLV_REAL="$(readlink -f /etc/resolv.conf)"
    BWRAP_ARGS+=(--ro-bind "$RESOLV_REAL" "$RESOLV_REAL")
  fi
fi

exec bwrap "${BWRAP_ARGS[@]}" "$@"
