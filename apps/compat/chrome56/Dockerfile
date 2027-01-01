FROM ubuntu:18.04
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends xvfb xdotool imagemagick python3 libgtk2.0-0 libnss3 libgconf-2-4 libasound2 libxss1 libxtst6 libcups2 libdbus-glib-1-2 fonts-dejavu-core x11-utils >/dev/null
RUN useradd -m u
USER u
