# Installing and running Couch

Couch has two parts: the Rust service (`service`) and the web server (`web`, Caddy). The service listens on loopback (`127.0.0.1:4185`) only. Caddy handles HTTPS, security headers, static files and `/t56/` for old TVs, and forwards only `/api/*` and `/img/*` to the service. With Docker there is a third, very small container, `net`: it holds the network and the open ports for the other two, so that each of them can be updated or restarted alone. A fourth, `pictures`, only starts when you ask for it: see "Small pictures while skipping" below.

## What you need

- Your own AIOStreams server, version 2.35 or newer (tried with 2.39), with one account per household. Couch uses its media server (the `/jellyfin` address), which is on unless `JELLYFIN_ENABLED=false`. Profiles with a PIN stay hidden in Couch.
- A TMDB key in your AIOStreams configuration (an access token or the short API key). Without one there, a free TMDB account with an API Read Access Token for Couch itself: see "The key for TMDB" below.
- A machine that runs Docker (`amd64` or `arm64`), or a Linux machine if you prefer to install it by hand. The `arm64` images have only run in an emulator so far.

## What Couch keeps about the people who use it

Couch has no accounts and no server of its makers, and sends them nothing. It does keep a diary on your own server (`diary.db`): what was played on which device and how that went, for at most 90 days, so that you can find out why something failed. **It is on from the start.** Tell the people you share Couch with, or turn it off with `COUCH_DIARY=off` in `.env`. Which outside services Couch asks for what, and how to turn them off, is in [sources.md](sources.md).

## What can play

Couch does not convert video. A file plays when the device can play it, and a browser can play less than the apps.

## Running with Docker

### 1. Get the files

```sh
git clone https://github.com/mees-kroes/couch.git
cd couch
cp .env.example .env
cp secrets/households.json.example secrets/households.json
cp secrets/metadata.env.example secrets/metadata.env
chmod 600 secrets/households.json secrets/metadata.env
```

The `service` container runs as its own user with UID `1000` and GID `1000`, with a read-only root filesystem except its state volume (`/var/lib/couch`). If your Linux account has UID `1000` (check with `id -u`), the container can read your mode-600 secret files as they are. If your UID is not `1000` or you run as root, change ownership of the two secret files:

```sh
sudo chown 1000:1000 secrets/households.json secrets/metadata.env
```

### 2. Fill in the secret files

Edit `secrets/households.json` with one entry per AIOStreams account. The outer group name (`"households"`) is only for you to read. Each household name (`"home"`) must be 1 to 20 lower-case letters or digits.

```json
{
  "households": {
    "home": {
      "uuid": "your-aiostreams-uuid",
      "password": "your-aiostreams-password"
    }
  }
}
```

You can also set `"password": null` and add the password later on an interactive prompt with `docker compose exec service couch admin password home`.

**The key for TMDB**

Couch asks TMDB for details and artwork, with the first of these that it finds:

1. a token of its own, `TMDB_READ_TOKEN` in `secrets/metadata.env`;
2. the TMDB access token in the household's AIOStreams configuration;
3. the TMDB API key in there.

So with a key in your AIOStreams configuration, leave `secrets/metadata.env` empty. Couch does need a token of its own when:

- your AIOStreams has one key for the whole server, in its own settings: AIOStreams does not show that one to Couch;
- you have several households that do not all have the same key in AIOStreams. Couch keeps what it got from TMDB once for everybody, and never uses the key of one household for another.

That is the free **API Read Access Token** under TMDB Settings -> API (not the short v3 API key):

```env
TMDB_READ_TOKEN=your-tmdb-api-read-access-token
```

Couch notices a new, changed or removed key in AIOStreams by itself, within about ten minutes. After a change in `secrets/metadata.env`, run `docker compose up -d`. Without a working key Couch starts all the same, but without new details and artwork, and `docker compose logs service` says what to do.

### 3. Fill in `.env`

Set `COUCH_ADDRESS` and `COUCH_AIO_URL` in `.env`. Both `COUCH_HOSTS` and `COUCH_CLIENT_IP_HEADER` follow from `COUCH_ADDRESS` automatically.

**With a public domain (automatic HTTPS):**

Give your domain an `A` record with the IPv4 address of this machine, and no `AAAA` record (why: "IPv6" below). Open ports `80` and `443` (TCP, plus `443` UDP for HTTP/3). Set:

```env
COUCH_ADDRESS=couch.example.org
```

Caddy fetches and renews the TLS certificate on its own and redirects HTTP to HTTPS. Browsers then only play films that come over `https:`. They also remember for a year that this name has a certificate, and refuse to open it without one. If you ever go back to plain `http://`, use another name or the address.

The certificate needs port `80` or `443` of that domain to reach Couch from outside. With other ports (`COUCH_HTTP_PORT`, `COUCH_HTTPS_PORT`) that only works when your router forwards `80` or `443` to them.

Docker opens these ports past `ufw`: a rule there does not close them.

A TV from before 2020 may not trust the certificate. Let Couch answer at its home address too, then that TV can use `http://192.168.1.50` while everybody else keeps using the domain:

```env
COUCH_HOSTS=192.168.1.50
```

**At home without a certificate (plain HTTP):**

Only for inside your own network: without a certificate, others on the way can read the household code and what everybody watches. Set `COUCH_ADDRESS` to your machine's home IP address or local name:

```env
COUCH_ADDRESS=http://192.168.1.50
```

Browsers then also play films that come over plain `http:`. When yours come from a machine at home, name that machine in `COUCH_STREAM_HOSTS` too, see "Where films may come from" below.

If this machine has more than one name or address at home, list the others in `COUCH_HOSTS` with commas between them, and with the port if it is not 80 (for example `COUCH_HOSTS=nas.local,nas`). Any other name gets one line that says where Couch answers.

If port `80` (or `443`) is already used on your home machine, set `COUCH_HTTP_PORT` (and `COUCH_HTTPS_PORT` if needed) and include the port in `COUCH_ADDRESS`:

```env
COUCH_ADDRESS=http://192.168.1.50:8080
COUCH_HTTP_PORT=8080
COUCH_HTTPS_PORT=8443
```

**Behind a proxy you already have (nginx, Caddy, Traefik, Nginx Proxy Manager):**

```env
COUCH_ADDRESS=couch.example.org
COUCH_BEHIND_PROXY=yes
COUCH_BIND=127.0.0.1
COUCH_HTTP_PORT=8080
COUCH_HTTPS_PORT=8443
```

Your proxy keeps the certificate and sends everything for that name to `http://127.0.0.1:8080`. Only this machine itself can open that port. `8443` stays unused; that line only leaves `443` to your proxy. The proxy has to pass on two things: the name that was asked for (`Host`) and the address of the visitor (`X-Forwarded-For`). Caddy, Traefik and Nginx Proxy Manager do that on their own. For nginx:

```nginx
server {
    listen 443 ssl;
    server_name couch.example.org;
    # ssl_certificate and ssl_certificate_key go here
    access_log off; # the addresses of the pictures hold a key of the device that asks for them

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host $http_host;
        proxy_set_header X-Forwarded-For $remote_addr;
    }
}
```

With `yes`, Couch believes what any private address says about the visitor. That is right as long as only your proxy can reach the port. Otherwise name the address your proxy comes from, for example `COUCH_BEHIND_PROXY=172.20.0.5` or `172.20.0.0/16`.

If your proxy runs in Docker itself, let `net` join its network in a file named `compose.override.yaml`, next to `compose.yaml`, and send the name to `http://couch:80`:

```yaml
services:
  net:
    networks:
      default:
      proxy:
        aliases: [couch]
networks:
  proxy:
    external: true
    name: proxy_default
```

`docker network ls` shows what the network of your proxy is called. Every container in that network can reach Couch, and with `yes` it is believed about who the visitor is. If you do not trust all of them, make a network that only your proxy and Couch are in.

Traefik does not need that address, but labels on `net` (`web` has no network of its own, so labels there do nothing). `websecure`, `letsencrypt` and `proxy_default` are names from your own Traefik:

```yaml
services:
  net:
    networks: [default, proxy]
    labels:
      - traefik.enable=true
      - traefik.docker.network=proxy_default
      - traefik.http.routers.couch.rule=Host(`couch.example.org`)
      - traefik.http.routers.couch.entrypoints=websecure
      - traefik.http.routers.couch.tls.certresolver=letsencrypt
      - traefik.http.services.couch.loadbalancer.server.port=80
networks:
  proxy:
    external: true
    name: proxy_default
```

**IPv6:**

Couch listens on IPv4 only, also when this machine has IPv6. Docker hands visitors who come over IPv6 to Couch under one single address, and then the wrong codes of one stranger make all of them wait. Devices with IPv6 come in over IPv4 by themselves, as long as your domain has no `AAAA` record.

If this machine can only be reached over IPv6, you need Docker 27 or newer, which can keep those visitors apart. Then put this in `compose.override.yaml`:

```yaml
services:
  net:
    ports:
      - "[::]:80:80"
      - "[::]:443:443"
      - "[::]:443:443/udp"
networks:
  default:
    enable_ipv6: true
```

If Couch is running already, use `docker compose down` and then `docker compose up -d`: a network only learns this when it is made.

**Pointing Couch at your AIOStreams server:**

Inside the containers, `127.0.0.1` is the containers' own network, not the host machine.

- If AIOStreams runs on another machine or domain:
  `COUCH_AIO_URL=https://aiostreams.example.org/jellyfin`
- If AIOStreams runs in another Docker container on this machine, let `net` join its network in `compose.override.yaml` (`docker network ls` shows the name) and set `COUCH_AIO_URL=http://aiostreams:3000/jellyfin`. AIOStreams needs no open port for this:

  ```yaml
  services:
    net:
      networks: [default, aiostreams]
  networks:
    aiostreams:
      external: true
      name: aiostreams_default
  ```

- If AIOStreams runs on this machine outside Docker:
  `COUCH_AIO_URL=http://host.docker.internal:3000/jellyfin`. It then has to listen on this machine's own address inside Docker, usually `172.17.0.1` (`docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}'` shows it).

Do not open AIOStreams to `0.0.0.0` on a machine that stands on the internet: everybody could then reach it without a certificate and without Couch in between.

Set `COUCH_COUNTRY` (two upper-case letters, for example `US` or `NL`) and `COUCH_LANGUAGE` (for example `en` or `nl`). Set `COUCH_CORS_ORIGINS=tizen` only if you use the packaged Samsung TV app.

**Where films may come from (`COUCH_STREAM_HOSTS`):**

Leave it empty when your films come straight from public addresses: every public address is fine then, and none at home.

When AIOStreams sends films through a proxy, or they come from a machine at home, name that host:

```env
COUCH_STREAM_HOSTS=192.168.1.50
```

It takes names and home addresses without a port, with commas between them (`proxy.example.org,nas.local`). As soon as something stands here, films and channels from any other address are refused, by the service and by the browser. Trailers, when you turned them on, still come from YouTube. If Couch has a certificate, the proxy needs one too: a page on `https:` cannot play a film that comes over `http:`.

Live TV in Firefox needs this line as well. The apps, the TVs and most browsers read the playlist of a channel themselves. Firefox does not, so there the page reads it, and it may only do that at the hosts named here. The proxy also has to let other pages read from it (`Access-Control-Allow-Origin`).

**Looking ahead (on by default):**

So that a film starts quickly, Couch asks AIOStreams in the background for what somebody is likely to watch next, at most 40 times a day per household. It only asks: nothing is downloaded before somebody presses Play. It does count towards the limits of your AIOStreams and its add-ons. `COUCH_LOOK_AHEAD=off` turns it off.

**Small pictures while skipping (optional):**

Whoever skips through a film can see a small picture of the place where the film would go on:

```env
COMPOSE_PROFILES=pictures
```

This line has to stand in `.env`. After `docker compose up -d` one more container runs, `pictures`, with `ffmpeg` in it. Nobody publishes its image: Docker builds it on this machine, from the folder you cloned. That takes a few minutes the first time and about 2 GB of free memory; the image is 540 MB. Pieces of films come from strangers, so this container has no network, none of your secrets, and nothing to write to except 1 MB of memory for its socket. A film that was open already has to be opened again.

Couch reads the index of the film and the one piece it needs, and only for places where somebody really skips to. When your films come through a proxy, each new picture is one more small question to it. The pictures are kept in `scenes.db`, at most 300 MB. A film without an index has no pictures; everything else goes on as usual.

To turn it off, take the line away, run `docker compose up -d`, and then `docker compose rm --stop --force pictures`.

**Live TV with channel numbers, a guide and live pictures (optional):**

Live TV works without this. With a settings file per country Couch also shows official channel numbers and logos, what is on now and next, and a picture of what a channel shows at this moment. [service/docs/tv.md](../service/docs/tv.md) explains the file. Use only sources you may use, then hand the file over in `compose.override.yaml` (after `docker compose up -d` Couch reads it):

```yaml
services:
  service:
    environment:
      COUCH_TV_GUIDES: /etc/couch/tv.json
    volumes:
      - ./tv.json:/etc/couch/tv.json:ro
```

**Other settings (optional):**

Every setting in [service/README.md](../service/README.md) may stand in `.env`, except the five that `compose.yaml` fixes for the container: `COUCH_HOUSEHOLDS`, `COUCH_STATE_DIR`, `COUCH_SITE_DIR`, `COUCH_LISTEN` and `COUCH_CLIENT_IP_HEADER`. Trailers, the weekly Top 10 and the second list of subtitles are off until you turn them on: [sources.md](sources.md) says how, and how to turn the others off. After every change in `.env` run `docker compose up -d`; `docker compose restart` goes on with the old settings.

**`compose.override.yaml`, with everything in it:**

What you add yourself all goes into this one file, and `docker compose` reads it by itself. `services:`, `networks:` and the name of each service stand in it once, however much you add. With a proxy and AIOStreams in Docker, the Android app ([docs/apps.md](apps.md#hosting-self-updates-on-your-own-couch-server)) and a settings file for live TV it looks like this:

```yaml
services:
  net:
    networks:
      default:
      proxy:
        aliases: [couch]
      aiostreams:
  web:
    volumes:
      - ./web-app-dist/app:/srv/couch/app:ro
  service:
    environment:
      COUCH_TV_GUIDES: /etc/couch/tv.json
    volumes:
      - ./tv.json:/etc/couch/tv.json:ro
networks:
  proxy:
    external: true
    name: proxy_default
  aiostreams:
    external: true
    name: aiostreams_default
```

`docker compose config --quiet` says nothing when the file is right.

### 4. Start Couch and connect a device

Start Couch (pulling the published images):

```sh
docker compose up -d
```

To build the images yourself from this folder instead of pulling them, run `docker compose up -d --build`. That takes a few minutes and about 2 GB of free memory.

Check that `web` and `service` are running and healthy, and `pictures` too when you turned it on (`net` only says that it runs):

```sh
docker compose ps
```

When `service` shows `healthy`, create a household code:

```sh
docker compose exec service couch admin code home
```

You will see an 8-character code such as `K7RM 4WQ9`. Open your Couch address in a browser, enter the code, and pick a profile (for example `Alex`).

The code is shown once, but it is not for one device: it keeps working for everybody who has it, for up to 40 devices, until you make a new one with the same command. Making a new one does not disconnect anybody. When a code ended up with the wrong person, make a new one and look with `couch admin devices home` who is connected.

AIOStreams allows 10 sign-ins in 5 minutes, so on the very first start profiles fill in over a few minutes.

Other `couch admin` commands work the same way:

```sh
docker compose exec service couch admin households
docker compose exec service couch admin devices home
docker compose exec service couch admin remove-device home <device-id>
docker compose exec service couch admin password home
docker compose exec service couch admin day
docker compose exec service couch admin troubles --new
docker compose exec service couch admin plays --days 7
```

## Installing by hand (systemd + Caddy or nginx)

You need a C compiler, `rsync`, Rust and Node 22. On Debian or Ubuntu, `sudo apt install build-essential rsync` gives the first two. Node has to be installed for the whole machine, because one of the commands below runs it with `sudo`; a Node from `nvm` is not found there. Every command starts in the top folder of the repository.

### 1. Build and install the service

Install Rust with `rustup` (`service/rust-toolchain.toml` pins the toolchain), then build. That takes a few minutes and about 2 GB of free memory:

```sh
cd service
cargo build --release --locked
sudo install -m 0755 target/release/couch /usr/local/bin/couch
cd ..
```

Create the `couch` system user, the secrets folder, and the secret files (owned by root, mode `600`, read by systemd through `LoadCredential`):

```sh
sudo useradd --system --home-dir /nonexistent --no-create-home --shell /usr/sbin/nologin couch
sudo install -d -o root -g root -m 0700 /etc/couch
sudo install -o root -g root -m 0600 secrets/households.json.example /etc/couch/households.json
sudo install -o root -g root -m 0600 secrets/metadata.env.example /etc/couch/metadata.env
```

Edit `/etc/couch/households.json` with your real values. `/etc/couch/metadata.env` has to be there, but the token in it may stay empty: see "The key for TMDB" above.

### 2. Publish the web page and old-TV build

`web/scripts/publish.sh` checks that an `index.html` is already present in the target folder, so create an empty placeholder on the very first install. Then publish the page and build `t56/`, the copy for old TVs:

```sh
sudo install -d -m 0755 /usr/local/share/couch/site
sudo touch /usr/local/share/couch/site/index.html
sudo web/scripts/publish.sh /usr/local/share/couch/site

cd apps/compat
npm ci --ignore-scripts --no-audit --no-fund
sudo node build.mjs --no-sample --site /usr/local/share/couch/site --out /usr/local/share/couch/site/t56
cd ../..
```

### 3. Install and start the systemd unit

```sh
sudo install -m 0644 service/deploy/couch.service /etc/systemd/system/couch.service
sudo systemctl edit couch
```

Put your settings in the drop-in file:

```ini
[Service]
Environment=COUCH_HOSTS=couch.example.org
Environment=COUCH_AIO_URL=http://127.0.0.1:3000/jellyfin
Environment=COUCH_CLIENT_IP_HEADER=x-real-ip
Environment=COUCH_COUNTRY=US
Environment=COUCH_LANGUAGE=en
```

For a home-only address with a custom port, include the port in `COUCH_HOSTS` (for example `COUCH_HOSTS=192.168.1.50:8080`). Start the service, give it a few seconds to make its databases, and create your first code:

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now couch
sleep 5
sudo -u couch couch admin code home
```

### 4. Put Caddy or nginx in front

The proxy must overwrite `X-Real-IP` with the real client address, never forward a header sent by the client.

**Caddy (`/etc/caddy/Caddyfile`):**

```caddyfile
couch.example.org {
	header {
		defer
		-Server
		Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; media-src 'self' blob: https:; frame-src https://www.youtube-nocookie.com; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
		Referrer-Policy "no-referrer"
		X-Content-Type-Options "nosniff"
		X-Frame-Options "DENY"
		X-Robots-Tag "noindex, nofollow"
		Strict-Transport-Security "max-age=31536000"
	}
	encode zstd gzip
	@service path /api/* /img/*
	handle @service {
		request_body {
			max_size 64KiB
		}
		reverse_proxy 127.0.0.1:4185 {
			header_up X-Real-IP {remote_host}
			transport http {
				keepalive off
			}
		}
	}
	handle {
		header Cache-Control "no-cache"
		# The Samsung TV app opens from the TV itself and reads the words of its language here.
		header Access-Control-Allow-Origin "*"
		root * /usr/local/share/couch/site
		file_server
	}
}
```

For a home-only setup without a certificate, replace `couch.example.org` with `http://192.168.1.50` (or `http://couch.local`), change `media-src 'self' blob: https:` to `media-src 'self' blob: https: http:`, and leave out the `Strict-Transport-Security` line.

Caddy gets the certificate by itself. Check the file and load it:

```sh
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl reload caddy
```

**nginx (`/etc/nginx/sites-available/couch.conf`):**

```nginx
server {
    listen 80;
    listen [::]:80;
    server_name couch.example.org;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name couch.example.org;

    ssl_certificate     /etc/letsencrypt/live/couch.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/couch.example.org/privkey.pem;

    server_tokens off;
    access_log off;
    gzip on;
    gzip_types text/plain text/css text/javascript application/javascript application/json image/svg+xml application/manifest+json;

    add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; media-src 'self' blob: https:; frame-src https://www.youtube-nocookie.com; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'" always;
    add_header Referrer-Policy "no-referrer" always;
    add_header X-Content-Type-Options "nosniff" always;
    add_header X-Frame-Options "DENY" always;
    add_header X-Robots-Tag "noindex, nofollow" always;
    add_header Strict-Transport-Security "max-age=31536000" always;

    location ^~ /api/ {
        client_max_body_size 64k;
        proxy_pass http://127.0.0.1:4185;
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header Connection "close";
        proxy_hide_header Content-Security-Policy;
        proxy_hide_header Referrer-Policy;
        proxy_hide_header X-Content-Type-Options;
        proxy_hide_header X-Frame-Options;
    }

    location ^~ /img/ {
        client_max_body_size 64k;
        proxy_pass http://127.0.0.1:4185;
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header Connection "close";
        proxy_hide_header Content-Security-Policy;
        proxy_hide_header Referrer-Policy;
        proxy_hide_header X-Content-Type-Options;
        proxy_hide_header X-Frame-Options;
    }

    location / {
        root /usr/local/share/couch/site;
        add_header Cache-Control "no-cache" always;
        # The Samsung TV app opens from the TV itself and reads the words of its language here.
        add_header Access-Control-Allow-Origin "*" always;
        add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; media-src 'self' blob: https:; frame-src https://www.youtube-nocookie.com; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'" always;
        add_header Referrer-Policy "no-referrer" always;
        add_header X-Content-Type-Options "nosniff" always;
        add_header X-Frame-Options "DENY" always;
        add_header X-Robots-Tag "noindex, nofollow" always;
        add_header Strict-Transport-Security "max-age=31536000" always;
    }
}
```

In nginx, adding `Cache-Control` inside `location /` drops `server`-level `add_header` directives, which is why the security headers are repeated inside `location /`. For a home-only HTTP server without TLS, listen on port `80`, add `http:` to `media-src`, and leave out the block that redirects and the `Strict-Transport-Security` lines.

nginx only starts when the two certificate files are there, so get them first (for example with `sudo apt install certbot python3-certbot-nginx`), then switch the site on:

```sh
sudo certbot certonly --nginx -d couch.example.org
sudo ln -s /etc/nginx/sites-available/couch.conf /etc/nginx/sites-enabled/
sudo nginx -t && sudo systemctl reload nginx
```

**With `COUCH_STREAM_HOSTS`:** the service refuses films from other hosts by itself. To have the browser refuse them too, put the same hosts in `media-src` in place of `https:`. Put them behind `connect-src 'self'` too, or live channels do not play in Firefox. For example: `connect-src 'self' https://proxy.example.org:*; media-src 'self' blob: https://proxy.example.org:*`. With Docker both happen by themselves.

### 5. Small pictures while skipping (optional)

Whoever skips through a film can see a small picture of the place where the film would go on. A second service with `ffmpeg` makes them. It has no network, no secrets and nothing to write to, and starts when Couch asks it for the first time:

```sh
sudo apt install ffmpeg
sudo install -m 0644 service/deploy/couch-scenes.socket service/deploy/couch-scenes.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now couch-scenes.socket
sudo systemctl edit couch
```

Add this line under `[Service]`, and then run `sudo systemctl restart couch`:

```ini
Environment=COUCH_SCENES_SOCKET=/run/couch-scenes.sock
```

A film that was open already has to be opened again. `systemctl status couch-scenes.socket` says whether it listens, and what goes wrong with a picture is in `journalctl -u couch-scenes`. To turn it off, take the line away, run `sudo systemctl restart couch`, and then `sudo systemctl disable --now couch-scenes.socket couch-scenes.service`.

More about it is in [service/README.md](../service/README.md#pictures-while-skipping).

## Keeping Couch up to date

With Docker (prebuilt images):

```sh
git pull
docker compose pull
docker compose up -d
```

`git pull` brings the newest `compose.yaml`. With the small pictures on, `pictures` is built from it too.

With Docker (built locally):

```sh
git pull
docker compose up -d --build
```

Browsers and apps check `version.json` in the background and reload quietly when idle, returning to the same profile and screen.

By hand:

```sh
git pull
(cd service && cargo build --release --locked)
sudo install -m 0755 service/target/release/couch /usr/local/bin/couch
sudo install -m 0644 service/deploy/couch.service /etc/systemd/system/couch.service
# Only when you use the small pictures while skipping:
if [ -e /etc/systemd/system/couch-scenes.service ]; then sudo install -m 0644 service/deploy/couch-scenes.socket service/deploy/couch-scenes.service /etc/systemd/system/; fi
sudo systemctl daemon-reload
sudo systemctl restart couch
sudo systemctl try-restart couch-scenes.service # does nothing when it does not run
(cd apps/compat && npm ci --ignore-scripts --no-audit --no-fund)

# Make the new page next to the old one, then put it in its place in one go
new=$(mktemp -d)
rsync -a /usr/local/share/couch/site/ "$new/"
web/scripts/publish.sh "$new"
(cd apps/compat && node build.mjs --no-sample --site "$new" --out "$new/t56")
sudo rsync -a --delete --chown=root:root --exclude=/app/ --exclude=/tv.apk --exclude=/version.json "$new/" /usr/local/share/couch/site/
sudo install -m 0644 "$new/version.json" /usr/local/share/couch/site/version.json
```

Your own settings stay: they are in the drop-in file, not in `couch.service`. `version.json` goes last, because devices look at it to see that there is something new.

## What to back up

Back up these files:

- `keep.db` in the state folder (`/var/lib/couch/keep.db` or inside the `couch-state` Docker volume). It holds hashed household codes and devices, profile settings, per-show audio/subtitle choices, rejected files, disliked titles, titles marked seen elsewhere, saved and watched Live TV channels, the keys Couch signs in to AIOStreams with, and passwords added with `couch admin password`. Codes and devices are hashed; those keys and passwords can be read by whoever has the file.
- Your `.env`, `compose.override.yaml`, `secrets/households.json`, `secrets/metadata.env` and `tv.json` if you have one (or `/etc/couch/*` and your systemd drop-in).
- Your Android signing keystore and Samsung TV author certificate folder (`~/.config/couch/tizen/`), if you build the native apps yourself.

You do **not** need to back up `couch.db`, `scenes.db`, `images/` or the IMDb ratings file: Couch makes them again on its own. `diary.db` is the logbook behind `couch admin day`, `troubles` and `plays`. Without a copy it starts empty again, and nothing else changes.

Stop the service and take every file whose name starts with `keep.db`. The newest changes can still be in `keep.db-wal`, so `keep.db` alone can miss a device you just connected, or even be empty.

```sh
docker compose stop service
(umask 077; docker compose run --rm -T --no-deps service sh -c 'cd /var/lib/couch && tar -cf - keep.db*' > ../couch-keep.tar)
docker compose start service
```

`umask 077` makes a file that only you can read, because of those keys and passwords. Keep the copy outside this folder.

To put it back, on this machine or on a new one where Couch has started once:

```sh
docker compose stop service
docker compose run --rm -T --no-deps service sh -c 'cd /var/lib/couch && mkdir -p back && tar -C back -xf - && rm -f keep.db* && mv back/keep.db* . && rmdir back' < ../couch-keep.tar
docker compose start service
```

Every device that was connected when you made the copy is connected again, and the code from then works. Without Docker it is the same: `sudo systemctl stop couch`, the same `sh -c '...'` part with `sudo` in front, and `sudo systemctl start couch`.

## Something goes wrong

- **The page only says "This Couch answers at ..."**: you opened another name or address than the one in `COUCH_ADDRESS`. Open that one, or add the name you use to `COUCH_HOSTS` in `.env` (with the port if it is not 80, for example `COUCH_HOSTS=nas.local:8080`) and run `docker compose up -d`.
- **`421 Unknown host`**: the `Host` header that reaches the service is not in `COUCH_HOSTS`. Check `COUCH_ADDRESS` in `.env` (including any non-default port like `:8080`). If you run another proxy in front of Couch, it has to pass on the original `Host` header.
- **Everybody has to wait after a few wrong codes, and you have a proxy in front**: Couch sees all visitors as one, the proxy. Set `COUCH_BEHIND_PROXY`, see "Behind a proxy you already have". Never set it without a proxy: visitors could then say themselves who they are.
- **For a while nobody can connect a new device ("Too many tries")**: somebody is guessing codes from many addresses. Couch checks about five codes a second for everybody together, so new devices have to wait along; devices that are connected notice nothing. Block those addresses in your firewall or proxy.
- **It worked, and now the page opens but says "Can't reach Couch right now"**: `docker compose restart` starts all its containers in the right order.
- **Films are found but none plays, and the log says `refused ... on a host that COUCH_STREAM_HOSTS does not name`** (`docker compose logs service`): AIOStreams sends them through a machine at home, or through a proxy that is not in the list. Add its name or address to `COUCH_STREAM_HOSTS`.
- **A channel plays in Chrome and in the app, but not in Firefox**: the host it comes from has to stand in `COUCH_STREAM_HOSTS`, and has to let other pages read from it. See "Where films may come from" above. Without Docker, `connect-src` in the file of your web server has to name that host too.
- **No small pictures while skipping**: `docker compose ps` has to show `pictures` as healthy, and `COMPOSE_PROFILES=pictures` has to stand in `.env` (`--profile pictures` behind the command is not enough: `service` does not hear about that). When the log says `nobody listens at the helper's socket`, `service` knows about it but `pictures` does not run. Some films have no index, and then there are none. Without Docker, look at `systemctl status couch-scenes.socket` and `journalctl -u couch-scenes`: without `ffmpeg` it says so there.
- **Service exits with `COUCH_CLIENT_IP_HEADER must be set`**: the service refuses to start for any non-local host without `COUCH_CLIENT_IP_HEADER` (usually `x-real-ip`), so all devices behind a proxy do not share one rate limit.
- **Service exits with `cannot read the file named by COUCH_HOUSEHOLDS` or `COUCH_METADATA_ENV`**: check that both files exist in `secrets/` (or `/etc/couch/`) and that UID `1000` can read them (`sudo chown 1000:1000 secrets/households.json secrets/metadata.env`).
- **Service exits with `COUCH_HOUSEHOLDS is missing or not usable`**: check JSON syntax, make sure `uuid` is not empty, and keep household names to 1–20 lower-case ASCII letters and digits with no duplicates.
- **Browser shows "Can't reach Couch right now" on the code screen**: check `docker compose ps` and `docker compose logs service` (or `journalctl -u couch`). This message appears for `421`, `502`, `503` or when the service has not started yet; wrong codes say "That code isn't right".
- **No artwork, and Home stays nearly empty**: Couch has no working key for TMDB. `docker compose logs service` (or `journalctl -u couch`) has a line that begins with `TMDB` and says what to do. See "The key for TMDB" above.
- **Profiles do not appear after the code**: check `COUCH_AIO_URL` and your AIOStreams credentials. AIOStreams has to be 2.35 or newer, without `JELLYFIN_ENABLED=false`. A profile with a PIN in AIOStreams stays hidden in Couch. If AIOStreams runs on the host, confirm it listens on the address of Docker's bridge (not only `127.0.0.1`) so `host.docker.internal` can reach it. A firewall on the host can be in the way too; with ufw, `sudo ufw allow from 172.16.0.0/12 to any port 3000 proto tcp` lets Docker's networks in. `docker compose exec web nc -z -w 3 host.docker.internal 3000 && echo reachable` tells whether it answers. Wait a few minutes on the first start if AIOStreams rate-limited sign-ins.
- **Local service diary**: run `docker compose exec service couch admin day` or `docker compose exec service couch admin troubles --new` to see recent upstream errors, playback outcomes and reports sent from devices.
