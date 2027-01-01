# Couch Shells

Thin wrappers that open the self-hosted Couch web app on Samsung TVs (**Tizen 4.0 and up**) and on **Android TV and phones**, plus a compatibility audit and Chromium 56 build step for the oldest TVs.

No host names, keys, or personal data are built in. Both TV and phone wrappers ask once for your Couch server address and remember it locally.

## Layout

| Folder | Purpose |
|---|---|
| [`compat/`](compat/) | AST-based JS/CSS compatibility scanner verified against `@mdn/browser-compat-data`, and sandboxed (`bwrap`) Chromium 56 build step (`compat/build.mjs`) that turns `site/` into `t56/` (classic `js/app.js`, server-served `js/tizen.js`, Chromium 56 CSS fallbacks, static Figtree weights, optional `version.json`) without touching `site/`. |
| [`bridge/`](bridge/) | One small ES5 playback, `abilities()`, and shell interface ([`bridge/couch-player.js`](bridge/couch-player.js), [`bridge/README.md`](bridge/README.md)) shared by Samsung AVPlay (direct in-window), Android Media3 ExoPlayer, and a standard browser `<video>` element. |
| [`tizen/`](tizen/) | Small Samsung Tizen TV web app package (`config.xml`, `icon.png`, `index.html`, `loader.js`, offline fonts): loads `<address>/t56/` (including `js/tizen.js` with AVPlay, abilities, remote keys, and offline copy/styles) fresh from the server on every launch so the server always wins, caches the last working offline screen in `localStorage`, exposes `window.CouchShell.about()`, and documents Developer Mode install + what requires a new `.wgt` in [`tizen/README.md`](tizen/README.md). |
| [`android/`](android/) | Minimal Android phone + Android TV (`LEANBACK_LAUNCHER`) project with WebView + Media3 ExoPlayer on the video chip of the device itself, self-updates from `<server>/app/android.json` (`android/scripts/write-manifest.sh`), crash reporting (`CouchAndroid.lastCrash()`, `CouchAndroid.about()`), dead-renderer recovery, and pinned Docker debug/signed-release builds limited to 3 GB RAM and 3 CPUs ([`android/README.md`](android/README.md)). |

## Quick Commands

Run all commands below from the top `apps/` folder:

```sh
# 1. Install compat/ dependencies once (inside bwrap; network only for npm ci)
./compat/sandbox.sh --allow-net -- npm ci --ignore-scripts --no-audit --no-fund

# 2. Compatibility audit (offline inside bwrap; only compat/ writable, empty HOME)
./compat/sandbox.sh -- node check.mjs

# 3. Build Chromium 56 bundle from read-only site/ -> compat/t56/ (offline inside bwrap, without sample data/art)
./compat/sandbox.sh -- node build.mjs --no-sample --out /work/t56

# 4. Build Android debug APK in Docker (3 GB RAM / 3 CPUs)
./android/build-apk.sh
```

## Licences

See [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) for every pinned dependency and its licence across `compat/`, `tizen/`, and `android/`.
