# Couch

A small service that sits in front of your own AIOStreams. It reads your household's profiles, history,
catalogues and Live TV, adds artwork and ratings, and hands finished pages and playback streams to a TV,
desktop or phone app. AIOStreams keeps owning what you watched and saved (`src/aio.rs` only reads; playing,
progress, saving and removing from Continue watching live in `src/playback.rs`).

## Build and test

`scripts/cargo-sandbox fetch` downloads the crates. Everything after that runs offline in bubblewrap, without your home folder:

    scripts/cargo-sandbox test
    scripts/cargo-sandbox clippy --all-targets -- -D warnings
    scripts/cargo-sandbox build --release

After a change of `Cargo.lock`, regenerate `THIRD_PARTY.txt` with `python3 scripts/notices.py`.
Run `python3 scripts/notices.py --check` to verify it is up to date.

## Settings

| Variable | What |
|---|---|
| `COUCH_HOUSEHOLDS` | File with accounts: `{"any group": {"home": {"uuid": "...", "password": "..." or null}}}`. Two more may stand beside those: `"user_agent"`, the name Couch goes by when it asks AIOStreams for this household (so that a rule there for one kind of TV counts here too), and `"live_tv_only_on"`, for example `"tizen 4.0"`: only devices with that in their own `User-Agent` get live TV |
| `COUCH_METADATA_ENV` | Optional file with `TMDB_READ_TOKEN=...`, see [The key for TMDB](#the-key-for-tmdb) |
| `TMDB_READ_TOKEN` | Optional TMDB API Read Access Token, when it is not in that file |
| `COUCH_SITE_DIR` | Folder of the front end |
| `COUCH_STATE_DIR` | Where it keeps its files |
| `COUCH_AIO_URL` | Default `http://127.0.0.1:3000/jellyfin` |
| `COUCH_LISTEN` | Default `127.0.0.1:4185`. Loopback only: put an HTTPS proxy in front |
| `COUCH_HOSTS` | Host names it answers to, with commas. Anything else gets a 421 |
| `COUCH_CLIENT_IP_HEADER` | Header in which your proxy puts the client's address. **Required** when `COUCH_HOSTS` names any non-local host (service refuses to start without it) |
| `COUCH_COUNTRY`, `COUCH_LANGUAGE` | Default `US` and `en` |
| `COUCH_IMAGE_CACHE_MB` | Default 1024 |
| `COUCH_LOGO_HOSTS` | Optional comma-separated public host names allowed for redirected Live TV channel logos (off if unset) |
| `COUCH_TV_GUIDES` | Optional JSON file with per-country official channel lists, event guides, live pictures, aliases, manual numbers and non-country prefixes (at most 1 MB; see [docs/tv.md](docs/tv.md); off if unset) |
| `COUCH_STREAM_HOSTS` | Optional comma-separated hosts films, downloads and live channels may come from; every other host is refused. Empty = every public host. A machine at home (`192.168.1.50`, `nas.local`, `nas`; no port) only counts when it stands here |
| `COUCH_GUIDE_CLOCK` | Default `utc`. Set to `cet` if the Live TV guide sends Central European clock times marked as UTC (`+1h` winter / `+2h` summer by the European rule) |
| `COUCH_SUBTITLE_LIST_URL` | Optional list where a subtitle is looked up that an add-on of AIOStreams could not get (off unless set; only asked when that happens, by the IMDb number of that one film or episode). Couch reads the format of `https://opensubtitles-v3.strem.io/subtitles` |
| `COUCH_INTROS_URL` | Optional override for the list of intros, recaps and credits (defaults to IntroDB's open data `segments.csv.gz`, fetched whole once a day, so nobody outside learns what you watch; set to empty `""` to turn it off) |
| `COUCH_CHART_URL` | Optional weekly country chart (off unless set). Couch reads the format of Netflix's `https://www.netflix.com/tudum/top10/data/all-weeks-countries.tsv` |
| `COUCH_TMDB_EXPORTS_URL` | Optional override for TMDB's daily collection export folder (defaults to `https://files.tmdb.org/p/exports`; mainly for tests) |
| `COUCH_CORS_ORIGINS` | Optional comma-separated exact origins allowed by CORS for packaged apps, plus `tizen` for packaged Samsung TV apps (off by default; `null` and `file://` are refused; see `docs/api.md` for Tizen browser caveat) |
| `COUCH_DIARY` | Default `on`. Set to `off` to disable `diary.db` completely |
| `COUCH_TRAILERS` | Default `off`: no title comes with a trailer, nothing is asked of YouTube, and the setting about trailers is not shown. With `on`, a title has a Trailer button, and on a TV the trailer of a title starts by itself, without sound, behind its name |
| `COUCH_LOOK_AHEAD` | Default `on`. Set to `off` to stop looking up streams ahead of time in the background |
| `COUCH_LOOK_AHEAD_HOURS` | Default `22` (1 to 720). Hours before a title is due to be looked up again |
| `COUCH_LOOK_AHEAD_PER_DAY` | Default `40` (0 to 500). Maximum background look-ups per household in a rolling 24 hours |
| `COUCH_SCENES_SOCKET` | Optional. Unix socket of the `couch scenes` helper, for [pictures while skipping](#pictures-while-skipping). Not set: no pictures |
| `COUCH_ZONE` | Optional IANA time zone name (for example `Europe/Amsterdam`) used by `couch admin day`; defaults to the system's time zone |
| `COUCH_SERVICE_ENV` | Optional file with an account to try things out with, shown as household `base` |

The files with accounts and the TMDB token are secrets: mode 600. Under systemd they come through `LoadCredential`, see `deploy/couch.service`.
The proxy must replace the client header, never pass on one that a client sent.

## The key for TMDB

Couch asks TMDB for details and artwork with the first of these that it finds:

1. `TMDB_READ_TOKEN`, when you set one for Couch;
2. the TMDB access token in the household's AIOStreams configuration;
3. the TMDB API key in there.

A key that AIOStreams has for the whole server does not count: AIOStreams shows nobody that one. What comes from TMDB is kept once for
all households, so with several households Couch only takes a key from AIOStreams that all of them have. It never uses the key of one
household for another. When they differ, set `TMDB_READ_TOKEN`.

Couch looks again every ten minutes, and every minute while it has no working key. So a new, changed or removed key needs no restart.
The key stays in memory: it is not in the log, the diary, the databases or any answer. Without a key Couch runs, but new titles have no
details or artwork. The log and `GET /api/health` (`tmdb`) then say what to do.

## Connecting a device

Run these as the user of the service:

    couch admin code home             # shows a code, once
    couch admin devices home
    couch admin remove-device home 1a2b3c4d
    couch admin password home         # for a household without a password in the file

## Reading the diary

    couch admin day [YYYY-MM-DD] [--zone Europe/Amsterdam] [--json] [--short]
    couch admin troubles [--new] [--json]
    couch admin trouble T-12
    couch admin trouble T-12 --done "what was repaired"
    couch admin plays [--days 7]
    couch admin diary [--hours 24]

## Pictures while skipping

While somebody skips or drags through a film, Couch can show a small picture of the place they go to. The film itself has everything for that: Couch reads the index of the file, fetches one key picture out of it (a few hundred KB) and turns it into a small JPEG.

It never decodes anything of a film in the service that holds the household's secrets. A second service, `couch scenes`, gets that one picture over a Unix socket and lets the distribution's `ffmpeg` look at it. It has no network, no secrets and nothing to write to.

To install it, install `ffmpeg`, copy `deploy/couch-scenes.socket` and `deploy/couch-scenes.service` to `/etc/systemd/system/`, run `systemctl daemon-reload` and `systemctl enable --now couch-scenes.socket`, give Couch `COUCH_SCENES_SOCKET=/run/couch-scenes.sock`, and restart Couch. A film that was open already has to be opened again. Without the helper everything works as before, only without pictures.

`systemctl status couch-scenes.socket` says whether it listens. The helper itself starts with the first picture, and what goes wrong there is in `journalctl -u couch-scenes`. To stop using it, take the setting out, restart Couch, and run `systemctl disable --now couch-scenes.socket couch-scenes.service`.

A picture is made when the page asks for it. That takes about a third of a second the first time, and after that it is kept. Couch makes none ahead of time: each one is a question to the server the film comes from, and a film has hundreds of them. Files that say nothing about where their pictures are (`avi`, `ts`) have none.

## What it keeps

- `couch.db`, `images/` and the ratings file are copies. Delete them whenever you like.
- `keep.db` has codes and devices (as hashes), settings, per-show choices, rejected files, disliked titles, titles marked seen elsewhere, saved/watched Live TV channels and added passwords. **Back this one up.**
- `diary.db` (mode 600) holds the local service diary and may be deleted at any moment; a full, broken or locked diary never slows down or stops the service.
- `scenes.db` (mode 600) has the small pictures for skipping, up to 300 MB of them, without the names of the films. A film goes when nobody skipped through it for a month. Delete the file whenever you like, and leave it out of your backups.

### Diary and privacy

The diary keeps 10-minute request and upstream latency/error summaries (by route pattern and upstream kind), slow (>1 s) or 5xx request lines, playback summaries (title, file quality/codecs/container/HDR/size/release, stalls, progress and outcome), starts/stops, panics, upstream outages, and app diagnostics or "Something is wrong" reports sent by connected devices. It never stores household codes, device or upstream tokens, passwords, stream addresses, file names, IP addresses, or the words typed in search (only character and result counts). Entries are kept for at most 90 days and at most 200 MB (oldest first out), and removing a device or household with `couch admin` deletes all of its diary records (signing out keeps them). Nothing ever leaves your server. Set `COUCH_DIARY=off` to disable the diary completely.

AIOStreams allows 10 sign-ins in 5 minutes, so after a first start the profiles fill in over some minutes.

The app talks to it as in [docs/api.md](docs/api.md). This product uses TMDB and the TMDB APIs but is not
endorsed, certified, or otherwise approved by TMDB. Information courtesy of IMDb (https://www.imdb.com). Used with permission. Both are for non-commercial use.
Streaming availability comes from JustWatch through TMDB.
Contains data from IntroDB (introdb.app), available under the ODbL (https://opendatacommons.org/licenses/odbl/1-0/).
TMDB data is cached for at most 6 months and none of it goes to an AI or ML model.
