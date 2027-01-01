#!/bin/sh
# Parses COUCH_ADDRESS into:
#   COUCH_MODE          - "https" (automatic certificate) or "http" (no certificate)
#   COUCH_HOST          - lower-case host (brackets kept for IPv6, no port)
#   COUCH_PORT          - explicit port or empty
#   COUCH_AT_HOME       - "yes" for a name or address that only exists inside a home network
#   COUCH_DERIVED_HOSTS - comma-separated Host header values for service COUCH_HOSTS

# What a host is: "ipv4", "ipv6" (without brackets) or "name". Lower case.
host_kind() {
  case "$1" in
    *:*) echo ipv6 ;;
    *[!0-9.]*) echo name ;;
    *) echo ipv4 ;;
  esac
}

# Whether a lower-case name or address only exists inside a home network. Nobody can give a certificate for those.
is_at_home() {
  case "$(host_kind "$1"):$1" in
    ipv4:10.*|ipv4:127.*|ipv4:169.254.*|ipv4:192.168.*) return 0 ;;
    ipv4:172.1[6-9].*|ipv4:172.2[0-9].*|ipv4:172.3[01].*) return 0 ;;
    # 100.64.0.0/10: Tailscale and the like.
    ipv4:100.6[4-9].*|ipv4:100.[7-9][0-9].*|ipv4:100.1[01][0-9].*|ipv4:100.12[0-7].*) return 0 ;;
    ipv6:::1|ipv6:f[cd]*|ipv6:fe[89ab]*) return 0 ;;
    name:localhost|name:*.localhost|name:*.local|name:*.lan|name:*.internal|name:*.localdomain|name:*.home.arpa) return 0 ;;
    ipv4:*|ipv6:*|name:*.*) return 1 ;;
    # One word, for example "pi" or "nas".
    *) return 0 ;;
  esac
}

parse_couch_address() {
  raw="${1:-}"
  # Trim leading and trailing spaces/tabs.
  raw="$(printf '%s' "$raw" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')"
  if [ -z "$raw" ]; then
    echo "COUCH_ADDRESS is empty. Set COUCH_ADDRESS in .env (for example couch.example.org or http://192.168.1.50)." >&2
    return 1
  fi

  # Reject whitespace, control characters, credentials, queries, fragments, or Caddyfile metacharacters.
  case "$raw" in
    *[[:space:]]*|*[[:cntrl:]]*|*@*|*\"*|*\'*|*\;*|*\{*|*\}*|*\#*|*\?*|*\\*)
      echo "COUCH_ADDRESS contains disallowed characters: $raw" >&2
      return 1
      ;;
  esac

  lower="$(printf '%s' "$raw" | tr '[:upper:]' '[:lower:]')"

  COUCH_MODE=""
  case "$lower" in
    http://*)
      COUCH_MODE="http"
      rest="${lower#http://}"
      ;;
    https://*)
      COUCH_MODE="https"
      rest="${lower#https://}"
      ;;
    *://*)
      echo "COUCH_ADDRESS must use http://, https://, or no scheme: $raw" >&2
      return 1
      ;;
    *)
      rest="$lower"
      ;;
  esac

  # Allow a single trailing slash, reject subpaths.
  rest="${rest%/}"
  case "$rest" in
    */*|"")
      echo "COUCH_ADDRESS must be a host (with optional :port), not a subpath: $raw" >&2
      return 1
      ;;
  esac

  COUCH_HOST=""
  COUCH_PORT=""
  host_bare=""

  case "$rest" in
    \[*)
      inside="${rest#\[}"
      case "$inside" in
        *\]*)
          host_bare="${inside%%\]*}"
          after="${inside#*\]}"
          ;;
        *)
          echo "COUCH_ADDRESS has an unclosed IPv6 bracket: $raw" >&2
          return 1
          ;;
      esac
      case "$host_bare" in
        ""|*[!0-9a-f:]*)
          echo "COUCH_ADDRESS has an invalid IPv6 address: $raw" >&2
          return 1
          ;;
      esac
      COUCH_HOST="[$host_bare]"
      case "$after" in
        "")
          COUCH_PORT=""
          ;;
        :*)
          COUCH_PORT="${after#:}"
          ;;
        *)
          echo "COUCH_ADDRESS has unexpected text after IPv6 address: $raw" >&2
          return 1
          ;;
      esac
      ;;
    *:*:*)
      # Bare IPv6 address without brackets (no port).
      case "$rest" in
        *[!0-9a-f:]*)
          echo "COUCH_ADDRESS has an invalid IPv6 address: $raw" >&2
          return 1
          ;;
      esac
      host_bare="$rest"
      COUCH_HOST="[$host_bare]"
      COUCH_PORT=""
      ;;
    *:*)
      host_bare="${rest%:*}"
      COUCH_PORT="${rest#*:}"
      host_bare="${host_bare%.}"
      COUCH_HOST="$host_bare"
      ;;
    *)
      host_bare="${rest%.}"
      COUCH_HOST="$host_bare"
      COUCH_PORT=""
      ;;
  esac

  if [ -z "$host_bare" ]; then
    echo "COUCH_ADDRESS is missing a host name or IP address: $raw" >&2
    return 1
  fi

  case "$COUCH_HOST" in
    \[*\]) ;;
    *)
      case "$host_bare" in
        *[!a-z0-9.-]*|-*|*-|*..*|.*|*.)
          echo "COUCH_ADDRESS has an invalid host name: $raw" >&2
          return 1
          ;;
      esac
      ;;
  esac

  if [ -n "$COUCH_PORT" ]; then
    case "$COUCH_PORT" in
      0*|*[!0-9]*|"")
        echo "COUCH_ADDRESS has an invalid port: $raw" >&2
        return 1
        ;;
    esac
    if [ "$COUCH_PORT" -lt 1 ] || [ "$COUCH_PORT" -gt 65535 ]; then
      echo "COUCH_ADDRESS port out of range (1-65535): $raw" >&2
      return 1
    fi
  fi

  COUCH_AT_HOME=no
  if is_at_home "$host_bare"; then
    COUCH_AT_HOME=yes
  fi

  # Without a scheme: no certificate for addresses and for names at home, because nobody can give one.
  if [ -z "$COUCH_MODE" ]; then
    if [ "$(host_kind "$host_bare")" = "name" ] && [ "$COUCH_AT_HOME" = "no" ]; then
      COUCH_MODE="https"
    else
      COUCH_MODE="http"
    fi
  fi

  if [ "$COUCH_MODE" = "http" ]; then
    default_port="80"
    published_port="${COUCH_HTTP_PORT:-80}"
  else
    default_port="443"
    published_port="${COUCH_HTTPS_PORT:-443}"
  fi
  if [ -z "$COUCH_PORT" ] || [ "$COUCH_PORT" = "$default_port" ]; then
    COUCH_DERIVED_HOSTS="${COUCH_HOST},${COUCH_HOST}:${default_port}"
    if [ -n "$published_port" ] && [ "$published_port" != "$default_port" ]; then
      COUCH_DERIVED_HOSTS="${COUCH_DERIVED_HOSTS},${COUCH_HOST}:${published_port}"
    fi
  else
    COUCH_DERIVED_HOSTS="${COUCH_HOST}:${COUCH_PORT}"
  fi

  export COUCH_MODE COUCH_HOST COUCH_PORT COUCH_AT_HOME COUCH_DERIVED_HOSTS
}
