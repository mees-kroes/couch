# Couch for Android (Phone & Android TV)

Minimal Android wrapper for both phones and Android TVs (Leanback launcher).

## Architecture

- **No built-in server address by default**: Without `COUCH_DEFAULT_SERVER`, asks once on first launch for your Couch server address and remembers it in `SharedPreferences`. An address typed with `https://` is used as typed, and so is `http://` with a port; `http://` without a port tries `https://` first; a bare public name (such as `couch.example.org`) tries `https://` only and never silently falls back to `http://`; a bare home address (IPv4 in `10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `127/8`, `100.64/10`; IPv6 `::1`, `fc00::/7`, `fe80::/10`; a single-label name; or a name ending in `.local`, `.lan`, `.home`, `.internal`, or `.home.arpa`) tries `https://` first and then `http://`. With `COUCH_DEFAULT_SERVER` (must start with `https://`, or `http://` for a home address only), opens that server straight away and saves it once it answers (if unreachable, shows the offline screen whose "Change address" button opens setup with the default pre-filled).
- **Single APK for phone and TV**: Declares both `LAUNCHER` (phone/tablet) and `LEANBACK_LAUNCHER` (Android TV), includes a monochrome `tv_banner`, marks `touchscreen` and `leanback` as `required="false"`, and appends `?view=tv&chrome=0` on TVs or `?view=phone&chrome=0` on phones.
- **Old WebView fallback**: Checks the device's Android System WebView Chromium version against `WebViewCompat.MIN_MODERN_CHROMIUM_MAJOR` (`105`, required for CSS Container Queries and `cqw`/`cqh` units in `css/base.css` and `css/phone.css`). When older, probes `<server>/t56/` once per launch and opens `/t56/` if it answers, otherwise `/`, with the same `CouchAndroid` bridge.
- **WebView + Media3 ExoPlayer behind one interface (the device's own video chip)**:
  - `PlayerView` (`SurfaceView`, non-focusable) sits directly behind a transparent `WebView`.
  - Media3 runs with `EXTENSION_RENDERER_MODE_OFF` and a hardware-only `MediaCodecSelector` for `video/*` (no bundled software video decoders; no transcoding). Only a device without any video chip (an emulator) gets Android's own software decoders. A film whose picture or sound the device cannot decode reports `'error'` with `NO_PICTURE` or `NO_SOUND` instead of playing sound over black, so the page takes another version (a live channel only for its picture).
  - **Bridge door (`window.CouchAndroid`) & WebView boundaries**:
    - `CouchDoor.kt` is the sole object bound to `window.CouchAndroid` and exposes only one `@JavascriptInterface` function: `enter(word)`, which returns the real `CouchPlayerBridge` (or `null`). Third-party frames such as trailer iframes cannot reach any player or shell function directly.
    - Where the WebView supports `DOCUMENT_START_SCRIPT` (`androidx.webkit`), a 32-byte random hex word generated once per launch with `SecureRandom` is injected as `window.__couchWord` exclusively into frames of the configured server's origin and compared in constant time (`MessageDigest.isEqual`), removing the previous script rule before adding a new one when the server changes. On older WebViews without `DOCUMENT_START_SCRIPT`, only the first `enter` call after the main page starts loading opens the door (`shouldInterceptRequest` with `isForMainFrame` and app-driven `loadUrl` reset it).
    - `CouchPlayerBridge.kt` (returned by `enter(word)`) exposes the `CouchPlayer` methods (`abilities()` filtered to hardware video decoders, `AudioCapabilities` passthrough, display resolution/HDR, and Media3's built-in containers/inside subtitles, plus 0-based per-kind track indices) and dispatches events to `window.__couchPlayerDispatch(event, payload)` — the exact same `CouchPlayer` interface used by `tizen/` and the browser `<video>` fallback in [../bridge/couch-player.js](../bridge/couch-player.js). `load`, `warm`, `swap`, and `setExternalSubtitle` accept only `http://` or `https://` URLs with a host (kept-on-phone films and their `/kept/<name>` subtitles resolve through their kept keys).
    - WebView runs with `allowFileAccess = false`, `allowContentAccess = false`, and `MIXED_CONTENT_NEVER_ALLOW`.
  - Text subtitles are forwarded via `Player.Listener.onCues` (`'cue'` events) so Couch renders them in `.player-words`; bitmap subtitles (PGS/VobSub) automatically display through `PlayerView.subtitleView`.
  - **Seamless version warm-up & swap (single `ExoPlayer`, single video decoder)**: `CouchAndroid.canSwap()` (`true`), `CouchAndroid.warm(json)` (empty string / `null` drops the warm buffer), and `CouchAndroid.swap(json)` preload another version of the film via Media3's `PreloadMediaSource` sharing the player's playback looper and `Allocator` (never opening a second player or second video decoder), keeping the current picture on screen via `PlayerView.setKeepContentOnPlayerReset(true)` until the new version renders its first frame. Warming stops at 20 s or 24 MB on phones / 12 MB on TVs or `isLowRamDevice` devices, yields whenever the playing film has 8 s or less buffered ahead, and releases after 2 minutes idle, on `stop`, on `load` of another address, on background (PiP is not background), or on `onTrimMemory`. `swap` takes over once at least 1.5 s is loaded from the current (or slightly aimed-ahead) second, emits `'swapped'` first followed by `'tracks'`, `'time'`, and `'state'`, emits `'swapfailed'` on error or 20 s timeout without disturbing what plays, suppresses old-film errors while a swap is in flight (taking over as soon as possible if the old film stalls or breaks), reuses warm buffers on `load` of the warm address, and falls back to `load` for live TV and trailers.
  - **Audio focus & headset**: ExoPlayer handles Android audio focus (`USAGE_MEDIA` / `AUDIO_CONTENT_TYPE_MOVIE`) and `ACTION_AUDIO_BECOMING_NOISY` on both TV and phone, so another app playing audio, a phone call, or unplugging headphones pauses playback automatically.
  - **Phone kept films & offline mode (not offered on TV)**:
    - On phones/tablets (`CouchPhonePlayerBridge`), `CouchAndroid.canKeep()` returns `true` (`false` on TV, where none of this runs). `keep(json)`, `keepStop(key)`, `keepRemove(key)`, `keepNow(key)`, `kept()`, and `online()` (plus `'kept'` and `'online'` events via `window.__couchPlayerDispatch`) let Couch download films and episodes for offline playback.
    - Downloads run two at a time in sequential 32 MiB byte-range pieces (`Range: bytes=a-b`, accepting only HTTP `206` with matching `Content-Range`, total size, and exact byte count), retrying after `2, 5, 15, 60 s`, then every `5 min` while online, always leaving at least 1 GiB free (`full` otherwise). Pictures (`picture`, `wide`) and subtitle tracks (`words`, with custom `headers` forwarded only to the configured server origin) are fetched first (up to 3 attempts each; missing assets never stop the film).
    - Transfers stay on unmetered Wi-Fi (`wifi`) unless `keepNow(key)` allows mobile data. Android 14+ uses a user-initiated data transfer job (`KeepTransferJobService`, `RUN_USER_INITIATED_JOBS`, `setUserInitiated(true)`, `setRequiredNetwork`); Android 7–13 uses a `dataSync` foreground service (`KeepTransferService`). Transfers continue when the app is closed or swiped away, show a single ongoing progress notification with a Stop button (and none afterwards, never logging or showing URLs), and pick up after a phone restart when Couch is opened.
    - Video files are saved to MediaStore `Movies/Couch` with `IS_PENDING = 1` on Android 10+ (or the app's own movies folder before Android 10), written through one open `"rw"` handle flushed after every finished piece, and verified for exact length before clearing `IS_PENDING` and transitioning to `done`. Metadata lives in `kept.json` (valid line-per-entry JSON array written whole to a temp file, fsynced, and swapped atomically; one broken line never loses the rest).
    - `load`, `warm`, and `swap` accept `{"kept": "<key>"}` (resolving the local MediaStore/file URI and any `/kept/<name>` subtitle to local storage); if the backing file was deleted or trashed in the gallery, it leaves the list and reports `KEPT_GONE`.
    - Local `/kept/<name>` posters, backdrops, and subtitles are served directly from the phone in `shouldInterceptRequest` strictly for same-origin requests and flat names in the kept list (supporting `Range` requests).
    - After a live start with internet, the app checks `<server>/files.json` in the background, reuses unchanged files, verifies size and SHA-256 of every file, and atomically activates the newest page release copy. When the server cannot be reached (no connection, or no answer within 4 s for the first page), `shouldInterceptRequest` serves the cached copy for all manifest files of that visit while leaving `/api/...` unanswered so the page detects offline mode and recovers automatically when internet returns.
  - **Phone downloads & landscape turn (not offered on TV)**: on phones/tablets (`CouchPhonePlayerBridge`), legacy `CouchAndroid.download(address, name)` remains available for older pages and hands `https://` film URLs to Android's system `DownloadManager` into the public `Downloads` folder with a progress/completion notification and a sanitized filename (no storage permission on Android 10+; asks once on Android 7–9). `CouchAndroid.turn(on)` switches to `SCREEN_ORIENTATION_SENSOR_LANDSCAPE`, hides system bars (swipe for transient bars), and allows the display cutout (`LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES`) while `on` is true; `turn(false)`, page reloads, renderer crashes, and the setup screen restore `SCREEN_ORIENTATION_UNSPECIFIED`, default cutout mode, and visible bars.
  - **Phone picture-in-picture & keeping the film in background (not offered on TV)**:
    - When a film, episode, or live channel is playing on a phone or tablet and you switch away (Home, recent apps, notification), playback continues in Android's floating picture-in-picture window (Android 12+ via `setAutoEnterEnabled(true)` and `sourceRectHint`; Android 8–11 via `onUserLeaveHint`; not offered below Android 8, for trailers, when paused/idle/ended/error, during setup/offline/permission overlays, when switched off in Android settings via `AppOpsManager`, or when the device lacks the PiP feature).
    - The floating window matches the video's aspect ratio (clamped between `0.42` and `2.39`), shows back 10 s / play-pause / forward 10 s buttons (`RemoteAction` with a non-exported receiver and immutable intents) whose play/pause icon tracks the real player state, and hides the WebView (`View.GONE`) so only the film and player-drawn subtitles appear without resizing the page while JavaScript keeps reporting progress.
    - Closing the floating window with its cross or locking the phone pauses playback and keeps the place (reporting `state: paused` and `time`). Returning to full screen restores the WebView and landscape/fullscreen state (`isTurned`) as it was.
    - Leaving the app without PiP pauses playback without clearing the film or sending `key: stop`. The WebView pauses 8 seconds after `onStop` (cancelled on return, never called while PiP is open) so the page can finish saving the current place. After 3 minutes in the background, ExoPlayer calls `stop()` to return hardware decoders and memory while keeping the media item, place, tracks, and volume, and calls `prepare()` paused on return.
  - **Voice search**: `CouchAndroid.canListen()`, `CouchAndroid.listen(language)`, and `CouchAndroid.stopListening()` bridge Android's system `SpeechRecognizer` (main thread only, one recogniser at a time, destroyed when done/paused/leaving, 12-second timeout, never logs recognised words) and dispatch `'voice'` events (`listening`, partial/final `heard`, or `off` with `silence`/`refused`/`stopped`/`failed`) via `window.__couchPlayerDispatch`. `AndroidManifest.xml` declares `RECORD_AUDIO`, `<uses-feature android:name="android.hardware.microphone" android:required="false"/>`, and `<queries>` for `RecognitionService`.
  - **TV remote**: Restores WebView focus automatically after permission, settings, offline overlays, and Home returns; translates OK (`DPAD_CENTER` / `ENTER`) preserving key repeat without WebView long-press hijacking so holding OK opens Couch's context menu; routes Back to the page (leaving the app from the first screen); stops playback synchronously and notifies the page when Home is pressed or the TV sleeps, restoring the opaque page on return.
- **Self-updates from your own Couch server (no store)**:
  - Checks `<server>/app/android.json` every time the app is opened (not twice within ten minutes) and every 6 hours while open, strictly on the configured server's own origin and over `https://` (`http://` only if the server itself was entered as `http://`). Transient failures (no answer, 5xx, HTML instead of JSON) retry every 15 minutes up to 4 times, then daily.
  - The page can also check on demand via `CouchAndroid.lookForUpdate()`, which reports progress through `'update'` events with `{ state: "coming" | "ready" | "newest" | "failed" }` and opens Android's own install confirmation when ready.
  - Asks the one-time "install unknown apps" permission at the very first start right after the server answers and before the page gets focus (never shown if already granted); falls back through per-package unknown-sources, generic unknown-sources, security settings, and general settings (hiding permanently if none opens). After "Later" or returning ungranted, asks again only when an update is waiting, at most once a week, never during playback. Re-checks the permission on every foreground.
  - Downloads newer APKs in the background to private storage and verifies exact file size, SHA-256 digest, runtime `packageName`, strictly higher `versionCode`, and exact same signing certificate via `PackageManager` before handing anything to `PackageInstaller`.
  - Android 12+ (`API 31+`): on TV, commits quietly (`UPDATE_PACKAGES_WITHOUT_USER_ACTION`, `USER_ACTION_NOT_REQUIRED`) in the background when nothing plays; on phones and tablets, schedules a `JobScheduler` job with a 30-minute minimum delay and commits quietly only if the app has been in the background for at least 30 minutes with nothing loaded in the player and no PiP window open (cancelled immediately on return and re-checked right before installing). If Android answers `STATUS_PENDING_USER_ACTION` anyway, abandons the session cleanly and falls back to the system prompt on the next foreground open (at most once a week, never during playback) while trying quiet install again for the next version.
  - Below Android 12: asks once on open via the system prompt (never during playback) and respects "no" for 7 days. The silence is about that one version: a newer one may ask again.
- **Crash reporting & diagnostics**:
  - Uncaught exceptions, Android 11+ ANRs (`ApplicationExitInfo`), and dead WebView renderers (`onRenderProcessGone`) are written to a small private file (`last_crash.json`) and returned once at the next start via `CouchAndroid.lastCrash()` (`time`, `kind`, `message`, `stack` up to 3000 chars, `version`; cleared after reading).
  - A dead WebView renderer never closes the app: the WebView is recreated and reloaded where it was.
  - `CouchAndroid.about()` returns `{platform, model, manufacturer, android, sdk, app_version, version_code, tv, update_waiting, updates_allowed}`.
- **Look & words**: Pure black (`#000000`), flat, solid white focus fill with black text, no borders/shadows/glow, bundled Figtree font (OFL-1.1), Dutch (informal "je") and English strings.

## Build Settings (All Optional)

Nothing personal or server-specific is stored in the source. Pass build settings via environment variables to `./android/build-apk.sh` (run from the top `apps/` folder):

| Variable | Default | Purpose |
|---|---|---|
| `COUCH_APP_ID` | `org.couch.shell` | Android `applicationId` (validated Java package name; Kotlin namespace stays `org.couch.shell`). Use your own ID to bind it to your own signing key. |
| `COUCH_DEFAULT_SERVER` | _(empty)_ | Full `https://` server address (or `http://` for a home address only) opened straight away on first launch (validated at build time; saved once the server answers). |
| `COUCH_VERSION_CODE` | `1` | Positive integer `versionCode` (increment on every release). |
| `COUCH_VERSION_NAME` | `0.<versionCode>` (`0.1.0` when unset) | Human-readable `versionName`. |
| `COUCH_KEYSTORE` | _(unset -> debug)_ | Path to release keystore outside this repo (mounted read-only at runtime; never in layers, logs, or outputs). |
| `COUCH_KEYSTORE_PASSWORD` | _(unset -> debug)_ | Keystore password (passed via env only, never printed). |
| `COUCH_KEY_ALIAS` | _(unset -> debug)_ | Key alias inside `COUCH_KEYSTORE`. |
| `COUCH_KEY_PASSWORD` | `COUCH_KEYSTORE_PASSWORD` | Optional separate key password. |

## Pinned Versions

| Component | Version | Licence |
|---|---|---|
| Base JDK image | `eclipse-temurin:17.0.14_7-jdk-jammy` | GPL-2.0-with-classpath-exception (container build tool only) |
| Android Command-Line Tools | `11076708` (`platforms;android-35`, `build-tools;35.0.0`, `platform-tools`) | Android SDK License |
| Gradle | `8.10.2` | Apache-2.0 |
| Android Gradle Plugin | `8.7.3` | Apache-2.0 |
| Kotlin | `2.0.21` | Apache-2.0 |
| `androidx.media3` (`exoplayer`, `exoplayer-hls`, `exoplayer-dash`, `ui`) | `1.5.1` | Apache-2.0 |
| `androidx.appcompat:appcompat` | `1.7.0` | Apache-2.0 |
| `androidx.core:core-ktx` | `1.15.0` | Apache-2.0 |
| `androidx.webkit:webkit` | `1.12.1` | Apache-2.0 |

## Licences

Full third-party licence texts (`OFL-1.1.txt`, `Apache-2.0.txt`) and a component list (`README.txt`) live in `android/app/src/main/assets/licences/` and are packaged inside every built APK under `assets/licences/`. See [../THIRD_PARTY_LICENSES.md](../THIRD_PARTY_LICENSES.md) for the complete list of runtime and build-only dependencies.

## Building in Docker (3 GB RAM / 3 CPUs)

No host Java or Android SDK is required. Run all commands below from the top `apps/` folder.

### Debug APK (no signing key needed)

Run from the top `apps/` folder:

```sh
./android/build-apk.sh
```

Output: `android/app/build/outputs/apk/debug/app-debug.apk`.

### Signed Release APK + Self-Update Manifest

Sign every release with one fixed keystore kept **outside** this repository (mounted read-only at runtime, never copied into an image layer, log, or output). Increment `COUCH_VERSION_CODE` on every release. Run from the top `apps/` folder:

```sh
COUCH_VERSION_CODE=7 \
COUCH_KEYSTORE=/path/outside/repo/couch-release.jks \
COUCH_KEYSTORE_PASSWORD='...' \
COUCH_KEY_ALIAS=couch \
./android/build-apk.sh
```

Output: minified, non-debuggable `android/app/build/outputs/apk/release/app-release.apk`.

To publish the APK, latest `couch.apk`, download page (`web-app/index.html`), and `app/android.json` manifest for self-updates (all written atomically via temp rename, with `android.json` written last and older `couch-*.apk` files kept), run from the top `apps/` folder:

```sh
./android/scripts/write-manifest.sh android/app/build/outputs/apk/release/app-release.apk /path/to/web-root
```

This writes `<out>/app/couch-7.apk`, `<out>/app/couch.apk`, `<out>/app/index.html`, and `<out>/app/android.json`:

```json
{"version_code": 7, "version_name": "0.7", "file": "couch-7.apk", "size": 2030595, "sha256": "..."}
```

## Running Plain JVM Unit Tests (Offline in Docker)

Run from the top `apps/` folder (after building a debug APK):

```sh
./android/scripts/run-tests.sh
```

## Installing via ADB (Phone or Android TV)

Enable **Developer options -> USB debugging** (or **Network debugging** on Android TV), then run from the top `apps/` folder:

```sh
adb connect <TV_OR_PHONE_IP>:5555   # for network ADB on TV
adb install -r android/app/build/outputs/apk/release/app-release.apk
```
