# Third-Party Dependencies and Licences

Every third-party package and build tool used in this repository is pinned to an exact version.

## 1. `compat/` (Node / npm — installed inside `bwrap` sandbox)

Pinned in `compat/package.json` and locked in `compat/package-lock.json`:

| Package | Version | Licence | Purpose |
|---|---:|---|---|
| `@fontsource/figtree` | `6.0.0` | OFL-1.1 | Static Figtree 400, 500, 600, 700 `.woff2` fonts (Latin and Latin-Ext) copied by `compat/build.mjs` for Chromium 56 |
| `@mdn/browser-compat-data` | `8.1.14` | CC0-1.0 | Official MDN browser compatibility data queried by `compat/check.mjs` |
| `acorn` | `8.19.2` | MIT | JavaScript AST parser for compatibility scanning and ES2017 output verification |
| `esbuild` | `0.28.2` | MIT | ES module bundler and JS downleveling to `--target=chrome56` |
| `@esbuild/*` (26 optional platform packages) | `0.28.2` | MIT | Optional per-OS/CPU platform binaries for `esbuild` locked in `compat/package-lock.json` |
| `postcss` | `8.5.35` | MIT | CSS AST parser and Chromium 56 fallback transformer |
| `postcss-value-parser` | `4.2.0` | MIT | CSS value parser for Color 4 `rgb()`, `env()`, `clamp()`/`min()`/`max()` |
| `regexpu-core` | `6.6.0` | MIT | Transpiles `\p{...}` Unicode property regex escapes for Chromium 56–63 |
| `jsesc` | `3.1.0` | MIT | Transitive dependency of `regjsparser` |
| `nanoid` | `3.3.20` | MIT | Transitive dependency of `postcss` |
| `picocolors` | `1.1.1` | ISC | Transitive dependency of `postcss` |
| `regenerate` | `1.5.0` | MIT | Transitive dependency of `regexpu-core` and `regenerate-unicode-properties` |
| `regenerate-unicode-properties` | `10.3.0` | MIT | Transitive dependency of `regexpu-core` |
| `regjsgen` | `0.9.0` | MIT | Transitive dependency of `regexpu-core` |
| `regjsparser` | `1.0.2` | BSD-2-Clause | Transitive dependency of `regexpu-core` |
| `source-map-js` | `1.3.0` | BSD-3-Clause | Transitive dependency of `postcss` |
| `unicode-canonical-property-names-ecmascript` | `2.0.1` | MIT | Transitive dependency of `unicode-match-property-ecmascript` |
| `unicode-match-property-ecmascript` | `2.0.0` | MIT | Transitive dependency of `regexpu-core` |
| `unicode-match-property-value-ecmascript` | `2.2.1` | MIT | Transitive dependency of `regexpu-core` |
| `unicode-property-aliases-ecmascript` | `2.2.0` | MIT | Transitive dependency of `unicode-match-property-ecmascript` |

### Generated Country Names (`compat/polyfills/regions.mjs`)

| Data | Source | Licence | Purpose |
|---|---|---|---|
| Localized country/region names | Unicode CLDR via Node's `Intl.DisplayNames` at build time | Unicode-3.0 | Embedded as plain text in the Chromium 56 bundle for browsers without `Intl.DisplayNames`. The licence text (`compat/polyfills/UNICODE-LICENSE.txt`) is copied next to the bundle as `t56/js/UNICODE-LICENSE.txt` |

## 2. `bridge/` and `tizen/`

- **Zero third-party JS/CSS packages.** Plain ES5 JavaScript and Chromium 56 CSS.
- **Bundled font in `tizen/fonts/`**: Figtree static Latin weights 400 and 600 (`figtree-latin-400-normal.woff2`, `figtree-latin-600-normal.woff2`), licensed under **SIL Open Font License 1.1 (`OFL-1.1`)** (copy included in `tizen/fonts/OFL.txt` and packaged into the `.wgt`).
- Runtime platform script referenced by `tizen/index.html` and provided by Samsung Smart TV firmware at runtime: `$WEBAPIS/webapis/webapis.js` (not bundled).

## 3. `android/` (App Dependencies — Shipped in the APK)

Full licence texts (`OFL-1.1.txt`, `Apache-2.0.txt`) and a component summary (`README.txt`) are bundled in `android/app/src/main/assets/licences/` and travel inside every built APK.

| Artifact / Asset | Version | Licence | Purpose |
|---|---:|---|---|
| `androidx.core:core-ktx` | `1.15.0` | Apache-2.0 | AndroidX core Kotlin extensions & system bar controller |
| `androidx.appcompat:appcompat` | `1.7.0` | Apache-2.0 | `AppCompatActivity` & back-press dispatcher |
| `androidx.webkit:webkit` | `1.12.1` | Apache-2.0 | `WebViewFeature` & `WebViewCompat.addDocumentStartJavaScript` for `CouchDoor` |
| `androidx.media3:media3-exoplayer` | `1.5.1` | Apache-2.0 | Hardware-accelerated media playback |
| `androidx.media3:media3-exoplayer-hls` | `1.5.1` | Apache-2.0 | HLS stream playback |
| `androidx.media3:media3-exoplayer-dash` | `1.5.1` | Apache-2.0 | MPEG-DASH stream playback |
| `androidx.media3:media3-ui` | `1.5.1` | Apache-2.0 | `PlayerView` video surface |
| `org.jetbrains.kotlin:kotlin-stdlib` | `2.0.21` | Apache-2.0 | Kotlin standard library (added by Kotlin Gradle Plugin `2.0.21`) |
| `com.google.guava:guava`, `com.google.guava:failureaccess` | `33.3.1-android`, `1.0.2` | Apache-2.0 | Brought along by Media3 |
| `org.jetbrains.kotlinx:kotlinx-coroutines-core`, `kotlinx-coroutines-android` | `1.6.4` | Apache-2.0 | Brought along by AndroidX |
| `org.jetbrains:annotations` | `13.0` | Apache-2.0 | Brought along by the Kotlin standard library |
| Every other `androidx.*` library that the ones above bring along | see `gradle :app:dependencies --configuration releaseRuntimeClasspath` | Apache-2.0 | Parts of AndroidX and Media3 |
| Material Icons (`ic_pip_back_10.xml`, `ic_pip_forward_10.xml`, `ic_pip_pause.xml`, `ic_pip_play.xml`) | — | Apache-2.0 | Picture-in-picture playback action icons in `android/app/src/main/res/drawable/` |
| Figtree static TTF (`figtree_regular.ttf` 400, `figtree_semibold.ttf` 600) | `2.002` | OFL-1.1 | UI font on Android setup and offline screens (`android/app/src/main/res/font/`) |

## 4. Build and Test Tools (Never Shipped)

These tools only run inside local build/test containers and are never bundled into the APK, `.wgt`, or `t56/` output.

| Tool / Image | Version | Licence | Where Used |
|---|---:|---|---|
| `eclipse-temurin` JDK base image | `17.0.14_7-jdk-jammy` | GPL-2.0-with-classpath-exception | Build-time JDK in `android/Dockerfile` and `tizen/tools/Dockerfile` |
| Ubuntu Jammy container tools (`ca-certificates`, `curl`, `unzip`) | Ubuntu Jammy | Various OSS licences | Download/unpack tools in `android/Dockerfile` |
| Android Command-Line Tools & SDK | `11076708` (`platforms;android-35`, `build-tools;35.0.0`, `platform-tools`) | Android Software Development Kit License | Build-time Android SDK in `android/Dockerfile` |
| Gradle | `8.10.2` | Apache-2.0 | Android build system (`android/Dockerfile`, `android/gradle/wrapper/gradle-wrapper.properties`) |
| Android Gradle Plugin (`com.android.application`) | `8.7.3` | Apache-2.0 | Android build plugin (`android/build.gradle.kts`) |
| Kotlin Gradle Plugin (`org.jetbrains.kotlin.android`) | `2.0.21` | Apache-2.0 | Kotlin compiler plugin (`android/build.gradle.kts`) |
| Tizen Studio CLI & signer binaries (`certificate-generator_0.1.6_ubuntu-64.zip`, `sdb_4.2.36_ubuntu-64.zip`, `new-common-cli_2.5.107_ubuntu-64.zip`) | `0.1.6` / `4.2.36` / `2.5.107` | Tizen SDK / Samsung licences | Build-time `.wgt` signing and SDB install in `tizen/tools/Dockerfile` |
| `ubuntu:18.04` test container (`xvfb`, `xdotool`, `imagemagick`, `python3`, `fonts-dejavu-core`, X11/GTK/NSS/ALSA runtime libs) | `18.04` | Various OSS licences | Local headless browser checks in `compat/chrome56/Dockerfile` |
| Chromium 56 Linux snapshot (`Linux_x64/433062/chrome-linux.zip`, mounted from host when present) | rev `433062` | BSD-3-Clause (and Chromium third-party licences) | Local TV-engine visual checks via `compat/chrome56/open.sh` |
