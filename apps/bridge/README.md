# Couch Playback & Shell Bridge (`CouchPlayer`)

One small, ES5-compatible (Chromium 56+) JavaScript interface shared by all three playback backends:

- **Samsung Tizen TV (`tizen/`)**: Samsung AVPlay (`webapis.avplay`) behind `<object type="application/avplayer">`, running directly in the same packaged page (`window.CouchTizenHost`) — no iframe, no cross-window `postMessage`.
- **Android Phone & TV (`android/`)**: AndroidX Media3 `ExoPlayer` behind a transparent `WebView`, bridged via `@JavascriptInterface` (`window.CouchAndroid`) and `window.__couchPlayerDispatch(...)`.
- **Normal Browser (`web`)**: A standard HTML5 `<video>` element via `CouchBridge.createHtml5Player(videoEl)`.

## Interface

```js
var player = window.CouchBridge.connect({ video: videoElement });
```

### Properties & Methods

| Member | Arguments / Returns | Description |
|---|---|---|
| `platform` | `'tizen' \| 'android' \| 'web'` | Active playback host |
| `abilities()` | `{ containers, video, audio, inside_subtitles, hdr, height }` | What this device can play directly (see below) |
| `load(source)` | `{ url?, kept?, startTime?, startPart?, bytes?, seconds?, autoplay?, isLive?, trailer?, subtitleUrl? }` | Opens media (`url` or a phone-kept `kept` key on Android phones/tablets; a missing kept file emits `'error'` with `code: 'KEPT_GONE'` and leaves the kept list). `startTime` in seconds; `startPart` (above `0`, below `0.98`) is the same place as a part of the whole and wins over `startTime`: the player goes there as soon as it knows how long the file is, before it shows anything, and a player that does not know the field is sent there by the page. `bytes` and `seconds` (size and length of the file) let the Android player work out how much of what was just seen fits in its memory, so a step back is there at once. `isLive: true` marks a channel: after a long stop it goes on with what is on now, not where it was. `trailer: true` marks a preview so Android phones will not pop it out into picture-in-picture. `autoplay` defaults to `true` |
| `play()` / `pause()` | — | Start/resume or pause playback |
| `seek(seconds)` | `number` | Seek to absolute position in seconds |
| `stop()` | — | Stop playback and hide the native video surface |
| `setAudioTrack(idOrIndex)` | `string \| number` | Select audio track by `track.id` or 0-based `track.index` among audio tracks |
| `setSubtitleTrack(idOrIndex)` | `string \| number \| null` | Select subtitle track by `track.id` or 0-based `track.index` among subtitle tracks (`null` = off) |
| `setExternalSubtitle(url)` | `string \| null` | Load external subtitle URL (`null` = clear) |
| `setSubtitleOffset(seconds)` | `number` | Shift subtitle timing in seconds |
| `setVolume(level)` / `setMuted(muted)` | `number (0..1)` / `boolean` | Audio level/mute (HTML5 `<video>` / Android; hardware-controlled no-op on Tizen) |
| `getState()` | `{ state, currentTime, duration, paused, audioTracks, subtitleTracks }` | Current snapshot |
| `on(event, fn)` / `off(event, fn)` | `string, Function` | Subscribe / unsubscribe (`on` returns an unsubscribe function) |
| `exit()` | — | Close the TV/phone wrapper (Back at root) |
| `openServerSettings()` | — | Open the server address setup screen |
| `download(address, name)` *(optional)* | `string, string` -> `boolean` | Android phones/tablets only (omitted on TV and web): hands an `https://` film URL to Android `DownloadManager` (public Downloads folder, sanitized filename, notification) and returns `true` when handed over |
| `turn(on)` *(optional, `CouchAndroid`)* | `boolean` | Android phones/tablets only (`CouchPhonePlayerBridge`, omitted on TV): `true` turns to sensor landscape, hides system bars (swipe to reveal), and enables short-edges display cutout; `false` (and page reload/crash/setup) restores unspecified orientation and bars; preserved when returning from picture-in-picture |
| `canListen()` / `listen(language)` / `stopListening()` *(optional, `CouchAndroid`)* | `() -> boolean` / `string` / `()` | Android voice search via system `SpeechRecognizer`; emits `'voice'` events (`{ state: 'listening' }`, `{ state: 'heard', text, final }`, `{ state: 'off', why: 'silence' \| 'refused' \| 'stopped' \| 'failed' }`) through `window.__couchPlayerDispatch` |
| `canPlayLive()` *(optional, browser only)* | `() -> boolean` | Whether live channels can play here: the browser reads HLS playlists itself (Chrome, Safari), or it can be fed (`MediaSource` with H.264 and AAC, as in Firefox). In the second case `vendor/hls.min.js` (hls.js, Apache-2.0) is fetched with the first channel; the page's `connect-src` has to name the hosts the channels come from. A shell that leaves this member out plays channels itself |
| `lookForUpdate()` *(optional, `CouchAndroid`)* | — | Android only: checks the configured server for a newer app right away and dispatches `'update'` events with `{ state: 'coming' \| 'ready' \| 'newest' \| 'failed' }` through `window.__couchPlayerDispatch` (when `'ready'`, Android asks permission/confirmation to install) |
| `canSwap()` / `warm(source)` / `swap(source)` *(optional, `CouchAndroid`)* | `() -> boolean` / `{ url?, kept?, startTime?, bytes?, seconds? } \| null` / same as `load` | Seamless version switch on a single player: `canSwap()` returns `true`; `warm` quietly preloads another address or `kept` key from `startTime` (empty / `null` lets go, no events, capped at 20 s and 24 MB phone / 12 MB TV or low-RAM, yields unless the playing film has > 8 s ahead, reused by `load` or `swap`); `swap` keeps playing/showing the old version until >= 1.5 s of the new one is loaded at the current second (live TV and trailers use `load`), then replaces per-film state and emits `'swapped'` (`{ currentTime }`) followed by `'tracks'`, `'time'`, `'state'`, or `'swapfailed'` (`{ code, message }`, including `KEPT_GONE` if a kept file disappeared) on error / 20 s timeout |
| `canKeep()` / `keep(json)` / `keepStop(key)` / `keepRemove(key)` / `keepNow(key)` / `kept()` / `online()` *(optional, `CouchAndroid`)* | `() -> boolean` / `string -> boolean` / `string` / `string` / `string` / `() -> string` / `() -> boolean` | Android phones/tablets only (`canKeep()` returns `false` on TV): downloads and manages kept films/episodes on the phone (`Movies/Couch` on Android 10+, app folder before that) with 32 MiB Range pieces, Wi-Fi default (`keepNow` allows mobile data), two concurrent transfers, 1 GiB free-space guard, `/kept/<name>` local posters/subtitles, and cached offline page serving (`files.json`). Emits `'kept'` (one kept entry on every state change and at most twice per second while coming in) and `'online'` (`{ online: boolean }`) |

### `abilities()` Format

Lower-case codec and container vocabulary:
- `containers`: subset of `["mkv", "mp4", "ts", "webm"]`
- `video`: subset of `["h264", "hevc", "av1", "vp9"]`
- `audio`: subset of `["aac", "mp3", "ac3", "eac3", "dts", "truehd", "opus", "flac", "vorbis"]`
- `inside_subtitles`: subset of `["srt", "ass", "vtt", "pgs", "vobsub", "dvbsub"]` (`vobsub`: the pictures of a DVD, `dvbsub`: those of a broadcast). Only what really shows: a player that is given a kind it cannot decode stops the film
- `hdr`: `boolean`
- `height`: `number` (e.g. `1080`, `2160`, `4320`)

Sources per platform:
- **Samsung Tizen**: official Samsung TV Video Specifications per model year (no `dts` since 2018; `av1` from 2020 / Tizen 5.5 onward; `srt` internal subtitles per General Specifications Table 3), screen height via `webapis.productinfo` (`is8KPanelSupported` / `isUdPanelSupported`), HDR via `webapis.avinfo.isHdrTvSupport()`.
- **Android**: `MediaCodecList` decoders, display `Mode.physicalHeight` / `HdrCapabilities`, plus containers (`mkv`, `mp4`, `ts`, `webm`) and inside subtitles (`srt`, `ass`, `vtt`, `pgs`, `dvbsub`) decoded directly by Media3 1.5.1.
- **Browser**: `HTMLMediaElement.canPlayType()` and `MediaSource.isTypeSupported()`, `inside_subtitles: []`, `(dynamic-range: high)`, and `screen` height.

### Track Objects & Events

Each item in `'tracks'` (`{ audio: Track[], subtitles: Track[] }`) has:
```js
{ id: 'av:3', index: 0, language: 'nl', label: 'nl', active: false }
```
`index` is always the 0-based number among tracks of the same kind (first subtitle in the file = `0`, first audio track = `0`).

Events: `'state'`, `'time'`, `'tracks'`, `'cue'`, `'ended'`, `'error'`, `'key'`, `'voice'`, `'update'`, `'swapped'`, `'swapfailed'`, `'kept'`, `'online'`.

- **`'kept'` / `'online'` payloads** (Android phones/tablets only): `'kept'` carries one entry of `kept()` (`{ key, file, state, bytes, got, added_ms, info, picture, wide, words }`, where `state` is `'waiting' | 'wifi' | 'coming' | 'done' | 'address' | 'full' | 'failed'`) at every state change and at most twice a second while downloading; `'online'` carries `{ online: boolean }` whenever connectivity changes.

- **`'swapped'` / `'swapfailed'` payloads** (`CouchAndroid.swap()`): `'swapped'` carries `{ currentTime }` (seconds) as the very first event of the new version before its `'tracks'`, `'time'`, and `'state'`; `'swapfailed'` carries `{ code, message }` when the new version errors or is not ready within 20 s while what was on keeps going.
- **`'update'` payload** (Android `CouchAndroid.lookForUpdate()`): `{ state: 'coming' | 'ready' | 'newest' | 'failed' }` (`'coming'` while downloading a newer APK, `'ready'` once verified and handed to Android's installer, `'newest'` when already up to date, `'failed'` on error).
- **Leaving the app on Android**: Android TV stops playback on Home/sleep and sends `key` `{ action: 'stop' }`. Android phones and tablets instead continue active playback in picture-in-picture (hiding the WebView while JS keeps reporting `'time'`) or pause without sending `'stop'` (reporting `'state': 'paused'` and `'time'`, giving JS 8 seconds to finish saving progress before pausing the WebView, and keeping the film ready on return).

## Video Transparency Convention (Tizen & Android)

Both native shells render hardware video in a layer directly behind the UI:
- **Tizen**: `<object id="av-player" type="application/avplayer">` in the same packaged document behind `#frame`/`#screen`.
- **Android**: Media3 `PlayerView` (`SurfaceView`) behind a `WebView` with `Color.TRANSPARENT`.

When `player.platform !== 'web'` and playback is active, adding `has-video` makes the page and `.player` transparent so hardware video shows cleanly behind Couch's controls and `.player-words`.
