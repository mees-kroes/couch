# Developing Couch

## The parts and what talks to what

- **`service/`** (Rust, Axum, bundled SQLite via `rusqlite`, `ureq` with `rustls`): listens on loopback (`127.0.0.1:4185`) only. Talks to your AIOStreams server (`/jellyfin` API for profiles, history, catalogues, Live TV, streams and progress), TMDB (metadata, artwork and JustWatch availability), IMDb's ratings dataset, IntroDB's segments list and, only when somebody turns them on, Netflix's weekly country chart and a public OpenSubtitles list (see [sources.md](sources.md)). Serves `/api/*` and `/img/*`. Full API contract is in [service/docs/api.md](../service/docs/api.md) and recommender rules are in [service/docs/recommender.md](../service/docs/recommender.md).
- **`web/`** (plain HTML, CSS and ES modules in `web/site/`, no build step for modern browsers): TV, desktop and phone interfaces in one page. Calls `/api/*` and `/img/*` on the same origin (or `window.COUCH_BASE` when loaded from the Samsung TV package). Talks to playback backends through `web/site/js/couch-player.js`, copied from `apps/bridge/couch-player.js`. `web/site/vendor/` holds the one library in it, [hls.js](https://github.com/video-dev/hls.js) 1.7.5, unchanged: only a browser that cannot read the playlist of a live channel itself (Firefox) fetches it, with the first channel. `web/test/live-browser.test.mjs` knows its SHA-256; change that with the file when you renew it.
- **`apps/compat/`**: audits `web/site/` against `@mdn/browser-compat-data` (`check.mjs`) and compiles the Chromium 56 bundle (`t56/`) for Tizen 4.0 and older Android WebViews (`build.mjs`).
- **`apps/bridge/`**: shared ES5 `CouchPlayer` interface (`couch-player.js`) used by browser `<video>`, Android ExoPlayer and Samsung AVPlay.
- **`apps/android/`**: Kotlin Android phone and Android TV wrapper (`WebView` + Media3 ExoPlayer on the device's own video chip).
- **`apps/tizen/`**: minimal Samsung Tizen `.wgt` loader that boots `<server>/t56/`.
- **`apps/web-app/`**: small download page published at `/app/` by `apps/android/scripts/write-manifest.sh`.
- **`service/crates/key-pictures/`** and **`couch scenes`** (`service/src/scene_maker.rs`, `Dockerfile` target `pictures`): the small pictures while skipping. The crate finds one key picture through the index of a film; the helper lets `ffmpeg` make a JPEG of it, without a network and without secrets.
- **Reverse proxy (`Dockerfile` target `web`, Caddy)**: terminates TLS, sets CSP and security headers, limits `/api/*` and `/img/*` request bodies to 64 KiB, overwrites `X-Real-IP`, disables keepalive to the service, and serves `web/site/` plus `t56/`.

## Trying the front end without a server (`?demo=1`)

You can run the full TV, desktop and phone UI with built-in sample films and channels without AIOStreams or the Rust service. Serve `web/site/` on loopback:

```sh
python3 -m http.server 8080 --directory web/site --bind 127.0.0.1
```

Then open `http://127.0.0.1:8080/?demo=1` in a browser. Useful query parameters:

- `view=tv`, `view=desktop`, or `view=phone` picks the layout.
- `chrome=0` hides the preview bar.
- `trailers=on` gives the samples their trailers, in YouTube's player. Without it nothing is asked of YouTube.
- `lang=nl` (or any code in `web/site/lang/`) switches language; `lang=stretched` switches to a made-up 40% longer language with Cyrillic and Greek letters to check overflow and hardcoded text.
- `find=0`, `find=5`, or `find=20` controls how long the sample search spinner runs; `nothing=1` simulates no playable stream found.

## Running tests

### Service (Rust)

```sh
cd service
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

`service/scripts/cargo-sandbox` can run these offline inside bubblewrap after `scripts/cargo-sandbox fetch`.

### Web front end (Node 22)

```sh
cd web
./scripts/test.sh
```

`./scripts/test.sh` runs `node --test test/*.test.mjs` with a 1.5 GB V8 memory limit. The tests also verify that the three generated files are up to date:

- `node web/scripts/faces.mjs` -> `web/site/js/faces.js` (after changing SVGs in `web/site/assets/avatars/`)
- `node web/scripts/languages.mjs` -> `web/site/lang/index.js` (after adding or editing `web/site/lang/*.json`)
- `node web/scripts/preload.mjs` -> `<link rel="modulepreload">` tags in `web/site/index.html` (after changing static ES imports)

### Publishing an APK

`apps/android/scripts/write-manifest.test.py` checks the script that puts an APK on a server, with small made-up APKs:

```sh
python3 -I apps/android/scripts/write-manifest.test.py
```

### Docker start scripts

`docker/test.sh` checks which Caddyfile and which host names come out of the settings in `.env`. It needs no Docker and no network:

```sh
docker/test.sh
```

### Bridge and old-TV compatibility build

```sh
node apps/bridge/couch-player.test.js

cd apps/compat
npm ci --ignore-scripts --no-audit --no-fund
node check.mjs --site ../../web/site
node build.mjs --no-sample --site ../../web/site --out ./t56
```

If you edit `apps/bridge/couch-player.js`, copy the exact same file to `web/site/js/couch-player.js`.

### Android app (Docker, 3 GB RAM / 3 CPUs)

```sh
./apps/android/build-apk.sh
./apps/android/scripts/run-tests.sh
```

### Samsung TV package (Docker, and Python 3 with `cryptography` for `check.sh`)

```sh
cd apps/tizen
./build.sh
./check.sh out/couch.wgt
```

## Making a release, also in a fork of your own

A tag such as `v1.2.3` starts `.github/workflows/release.yml`. It first runs every check of `ci.yml`. Then it builds two images for `amd64` and `arm64` and puts them under the name of whoever owns the repository: `ghcr.io/<owner>/couch` and `ghcr.io/<owner>/couch-web`. In a fork that is you. The image for `pictures` has `ffmpeg` in it and is not published: everybody who wants it builds it at home.

1. Open the **Actions** tab. When GitHub asks there whether it may run the workflows of this fork, say yes.
2. Push the tag: `git tag v1.2.3 && git push origin v1.2.3`.
3. After the first release GitHub keeps the packages private. Open each one under **Packages -> Package settings -> Change visibility** and make it public, or a server cannot fetch it without signing in.
4. On your server, set `COUCH_IMAGES_OF=<owner>` in `.env` (your name on GitHub, in lower case). `docker compose pull` then fetches your images and not the original ones.

The same workflow can build the Android app and put it on the release page. It skips that until these are set under **Settings -> Secrets and variables -> Actions**:

| Name | Kind | What it is |
|---|---|---|
| `ANDROID_KEYSTORE_BASE64` | secret | Your signing keystore as text: `base64 -w0 couch-release.jks` (how to make one: [apps.md](apps.md#signed-release-apk)) |
| `ANDROID_KEYSTORE_PASSWORD` | secret | The password of that keystore |
| `ANDROID_KEY_ALIAS` | secret | The name of the key in it, for example `couch` |
| `ANDROID_KEY_PASSWORD` | secret, optional | Only when the key has a password of its own |
| `ANDROID_APP_ID` | variable, optional | Your own package name, for example `org.example.couch`. Never change it afterwards |

If you would rather not give GitHub your signing key, build the APK on your own computer ([apps.md](apps.md#signed-release-apk)) and add it to the release page by hand.

The number by which Android knows what is newer follows from the tag: `v1.2.3` becomes `10203`. The app only updates to a higher number, so never go back with a tag, and use the same rule for an APK you build by hand (`COUCH_VERSION_CODE=10203`).

## Adding a language

The front end ships 20 languages in `web/site/lang/*.json`. English (`en.json`) is bundled into `web/site/lang/index.js`; every other language is fetched as JSON when chosen.

1. Copy `web/site/lang/en.json` to `web/site/lang/<code>.json` (for example `ja.json`).
2. Set `"name"` to the language's own name and `"decimal"` to `"."` or `","`. Translate every value under `"text"`, keeping every `{placeholder}` name unchanged.
3. Check plural rules in `web/site/js/plurals.js`. The default rule is `one` (for `1`) and `other`. If your language uses another plural rule (such as `zeroOne`, `polish`, `eastSlavic`, `czech`, `romanian`, `otherOnly`, or a new rule), add the code to `BY_LANGUAGE` in `web/site/js/plurals.js` and supply every matching plural key in `<code>.json`.
4. Add `"lang.<code>"` to the language files so settings menus can display the language name.
5. Regenerate `web/site/lang/index.js`:

```sh
node web/scripts/languages.mjs
```

6. Change the number of languages in `web/test/language.test.mjs` (`assert.equal(Object.keys(NAMES).length, ...)`), so that a language can never get lost unnoticed.
7. Run `cd web && ./scripts/test.sh`. `language.test.mjs` verifies that every key, placeholder, and plural form (`0` to `120`) is present, that no UI text is hardcoded in JavaScript, and that single-line labels fit on TV, desktop and 360px phone tabs.

## Working on the front end

- **New page**: add the route in `web/site/js/routes.js`, then add a `<name>Screen(route, snap)` method in `tv.js`, `desktop.js` and `phone.js` (`show()` calls it by name). Menu items and order live in `web/site/js/nav.js`.
- **Data**: every view reads data only through `web/site/js/source.js`. Only `web/site/js/demo.js` may import from `web/site/data/` (enforced by `web/test/files.test.mjs`).
- **Copy**: always use `tr('key')` and add the key to every `web/site/lang/*.json` file (then run `node web/scripts/languages.mjs`). When you add a new JS file that calls `tr()`, add its name to the `files` list in `web/test/language.test.mjs`.
- **TV focus**: a TV screen is a list of zones `{ id, els, view?, track?, anchor?, onFocus? }` in a `FocusGrid` (`web/site/js/focus.js`). `begin()` sets up the hero, rows and rail; `addRow({ id, name, items })` adds film rows; other zones go through `add(zone)`; `finish(snap)` restores focus; `paintRows()` marks, slides and loads pictures near focus.
- **Desktop and phone focus**: desktop uses browser focus, with `step()` moving between the containers listed in `lines()` in `web/site/js/desktop.js` (add new container classes there). Phone has no arrow keys.
- **Back, hold and menus**: `snapshot()` saves the current place so Back restores it. Holding OK on TV goes through `canHold` and `hold()` in `web/site/js/tv.js`. Card menus go through `openAsk` in `web/site/js/ask.js`.
- **Focus styling and old TVs**: selected items use a solid white fill with black text and no outlines; add new pressable classes to the lists at the top of `web/site/css/base.css`. Never put `:is()` or `:focus-visible` inside `.tv` rules, because Chromium 56 drops the whole rule.
- **Live TV**: handled by `liveScreen` in each view and `nowNext()` in `web/site/js/library.js`; `web/site/js/player.js` plays a channel when `route.channel` is set.
- **Layout checks**: `web/test/fake-dom.mjs` has no real layout engine, so visual overlap and spacing still need a check in a real browser with `?demo=1`.
- **Chromium 56 compatibility**: modern syntax such as `?.` and `??` is fine in `web/site/`, because `apps/compat/build.mjs` downlevels JS and CSS for old TVs — always run `apps/compat/build.mjs` after CSS or JS changes to make sure the TV compatibility gate passes.
