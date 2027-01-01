#!/bin/bash
# go.sh <out name> <url path> [xdotool keys...] : runs in the container
name=$1; url=$2; shift 2
cd /site && python3 -m http.server 8000 --bind 127.0.0.1 >/dev/null 2>&1 &
Xvfb :9 -screen 0 1920x1080x24 >/dev/null 2>&1 & export DISPLAY=:9; sleep 1.5
export GOOGLE_API_KEY=no GOOGLE_DEFAULT_CLIENT_ID=no GOOGLE_DEFAULT_CLIENT_SECRET=no
/c/chrome --no-sandbox --test-type --user-data-dir=/tmp/p --no-first-run --disable-gpu --disable-background-networking --enable-logging=stderr --v=0 --kiosk --window-position=0,0 --window-size=1920,1080 "http://127.0.0.1:8000/$url" > /tmp/log 2>&1 &
sleep ${FIRST:-7}; import -window root /out/$name-0.png; i=1
for k in "$@"; do if [[ $k == shot ]]; then import -window root /out/$name-$i.png; i=$((i+1)); elif [[ $k =~ ^[0-9.]+$ ]]; then sleep $k; else xdotool key $k; sleep 0.35; fi; done
grep -i "CONSOLE\|Uncaught\|error" /tmp/log | grep -v "dbus\|gpu\|libGL\|gconf\|GetDefaultAdapter\|audio" | head -20
/c/chrome --version 2>/dev/null
