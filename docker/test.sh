#!/bin/sh
# Checks what the start scripts of the two containers make of the settings in .env. Needs no Docker, no Caddy and no network.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

# In place of Caddy: shows the Caddyfile. In place of Couch: shows the names it would answer to, and where it asks for small pictures.
mkdir "$work/bin"
printf '#!/bin/sh\ncat "$3"\n' > "$work/bin/caddy"
printf '#!/bin/sh\necho "hosts=$COUCH_HOSTS header=$COUCH_CLIENT_IP_HEADER pictures=$COUCH_SCENES_SOCKET."\n' > "$work/bin/couch"
chmod +x "$work/bin/caddy" "$work/bin/couch"
for name in web service; do
  sed -e "s#/usr/local/lib/couch/parse-address.sh#$here/parse-address.sh#" -e "s#/usr/local/bin/couch\$#$work/bin/couch#" \
    "$here/$name-entrypoint.sh" > "$work/$name.sh"
done

start() { # <web|service> <NAME=value>...
  script=$1
  shift
  what="$script $*"
  code=0
  out=$(env -i PATH="$work/bin:$PATH" COUCH_CADDYFILE="$work/Caddyfile" "$@" sh "$work/$script.sh" 2>&1) || code=$?
}
wrong() {
  echo "WRONG $what: $1"
  failed=1
}
has() {
  for text in "$@"; do
    case "$out" in *"$text"*) ;; *) wrong "misses  $text" ;; esac
  done
}
hasnt() {
  for text in "$@"; do
    case "$out" in *"$text"*) wrong "has  $text" ;; *) ;; esac
  done
}
starts() { [ "$code" -eq 0 ] || wrong "stops with: $out"; }
refuses() {
  [ "$code" -ne 0 ] || wrong "starts anyway"
  has "$1"
}

# A domain: a certificate of its own, and no film without https.
start web COUCH_ADDRESS=couch.example.org
starts
has "
https://couch.example.org {" "Strict-Transport-Security" "connect-src 'self'; media-src 'self' blob: https:;" "X-Real-IP {client_ip}"
hasnt "auto_https" "trusted_proxies" "WARNING" "answers at"

# A domain, and the same Couch at home without a certificate. Another domain gets a certificate too.
start web COUCH_ADDRESS=couch.example.org "COUCH_HOSTS=192.168.1.50, NAS.local:80, films.example.org"
starts
has "
https://couch.example.org, http://192.168.1.50:80, http://nas.local:80, https://films.example.org {" "Strict-Transport-Security"
hasnt "auto_https" "WARNING"
start web COUCH_ADDRESS=couch.example.org "COUCH_HOSTS=nas.local { evil }"
refuses "COUCH_HOSTS takes host names"

# At home: no certificate, and one line for whoever comes by another name.
start web COUCH_ADDRESS=http://192.168.1.50
starts
has "
http://192.168.1.50:80 {" "auto_https off" "connect-src 'self'; media-src 'self' blob: https: http:;" "answers at http://192.168.1.50. "
hasnt "Strict-Transport-Security" "trusted_proxies" "WARNING"
start web COUCH_ADDRESS=192.168.1.50:8080 "COUCH_HOSTS=nas.local:8080, NAS"
starts
has "http://192.168.1.50:80, http://nas.local:80, http://nas:80 {" "answers at http://192.168.1.50:8080. "

# Plain http on the internet: it starts, but not without a word.
for address in http://couch.example.org http://10.example.org 203.0.113.5 http://172.32.0.1 http://100.128.0.1 'http://[2001:db8::5]'; do
  start web COUCH_ADDRESS="$address"
  starts
  has "WARNING: "
done
for address in nas http://nas.local http://couch.lan http://10.0.0.5 http://172.31.0.1 http://100.100.1.2 'http://[fd00::5]' localhost; do
  start web COUCH_ADDRESS="$address"
  starts
  hasnt "WARNING: "
done

# Behind a proxy that has the certificate: http inside, the rules of https, and only that proxy is believed.
for yes in yes ON true; do
  start web COUCH_ADDRESS=couch.example.org COUCH_BEHIND_PROXY=$yes COUCH_HTTP_PORT=8080
  starts
  has "
http://couch.example.org:80 {" "auto_https off" "trusted_proxies static private_ranges" "trusted_proxies_strict" \
    "Strict-Transport-Security" "media-src 'self' blob: https:;" "answers at https://couch.example.org. "
  hasnt "WARNING"
done
start web COUCH_ADDRESS=http://couch.example.org "COUCH_BEHIND_PROXY=172.20.0.5, 172.21.0.0/16"
starts
has "trusted_proxies static 172.20.0.5 172.21.0.0/16"
hasnt "WARNING" "private_ranges"
for no in "" no off; do
  start web COUCH_ADDRESS=couch.example.org COUCH_BEHIND_PROXY=$no
  starts
  hasnt "trusted_proxies" "auto_https"
done
for bad in traefik "private_ranges" "10.0.0.1 }" 'yes
yes'; do
  start web COUCH_ADDRESS=couch.example.org COUCH_BEHIND_PROXY="$bad"
  refuses "COUCH_BEHIND_PROXY takes yes"
done

# Films from named hosts only. The page itself may read from those too: that is how Firefox gets a live channel.
start web COUCH_ADDRESS=couch.example.org "COUCH_STREAM_HOSTS=Proxy.Example.org, b.example.org."
starts
has "connect-src 'self' https://proxy.example.org:* https://b.example.org:*; media-src 'self' blob: https://proxy.example.org:* https://b.example.org:*;"
start web COUCH_ADDRESS=http://nas "COUCH_STREAM_HOSTS=192.168.1.50"
starts
has "connect-src 'self' https://192.168.1.50:* http://192.168.1.50:*; media-src 'self' blob: https://192.168.1.50:* http://192.168.1.50:*;"
for bad in "a.example.org; script-src *" https://a.example.org 'a"b' 'a
b'; do
  start web COUCH_ADDRESS=couch.example.org COUCH_STREAM_HOSTS="$bad"
  refuses "COUCH_STREAM_HOSTS takes host names"
done

# Addresses nobody can mean.
for bad in "" couch.example.org/films ftp://couch.example.org 'couch"example' couch.example.org:99999 couch.example.org:0 user@couch.example.org '-couch' '[::1'; do
  start web COUCH_ADDRESS="$bad"
  refuses "COUCH_ADDRESS"
done

# The names Couch itself answers to.
start service COUCH_ADDRESS=couch.example.org
starts
has "hosts=couch.example.org,couch.example.org:443 header=x-real-ip"
start service COUCH_ADDRESS=couch.example.org COUCH_HTTPS_PORT=8443 COUCH_HOSTS=nas.local
starts
has "hosts=couch.example.org,couch.example.org:443,couch.example.org:8443,nas.local "
start service COUCH_ADDRESS=http://192.168.1.50:8080 COUCH_HTTP_PORT=8080
starts
has "hosts=192.168.1.50:8080 "

# Small pictures while skipping: only when the container that makes them runs too, or when somebody names a socket.
for profiles in pictures "debug,pictures" "debug, pictures" '*'; do
  start service COUCH_ADDRESS=couch.example.org "COMPOSE_PROFILES=$profiles"
  starts
  has "pictures=/run/couch-pictures/pictures.sock."
done
for profiles in "" picture off debug "no-pictures,pictures2"; do
  start service COUCH_ADDRESS=couch.example.org "COMPOSE_PROFILES=$profiles"
  starts
  has "pictures=."
done
start service COUCH_ADDRESS=couch.example.org COUCH_SCENES_SOCKET=/run/mine.sock
starts
has "pictures=/run/mine.sock."
start service COUCH_ADDRESS=couch.example.org COMPOSE_PROFILES=pictures COUCH_SCENES_SOCKET=/run/mine.sock
starts
has "pictures=/run/mine.sock."

[ "$failed" -eq 0 ] && echo "start scripts: all good"
exit "$failed"
