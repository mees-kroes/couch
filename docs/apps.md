# Couch apps

Couch works in any modern browser, and also comes with thin native apps for Android (phones and Android TVs) and Samsung TVs (Tizen 4.0 and newer). None of the source files contain a server address, key or personal data; on first start each app asks once for your Couch server address and remembers it.

## Putting Couch on a phone

### Android phone

Couch uses one APK for both phones and Android TVs (Android 7 / API 24 and newer). On phones and tablets it adds hardware video playback through Media3 ExoPlayer, picture-in-picture (Android 8+), landscape mode, voice search, and downloading films to keep offline (`Movies/Couch` on Android 10+).

1. Get the APK from your own Couch server (`https://couch.example.org/app/` if you host it there), from the GitHub Releases page (when published), or by building it yourself below. The app looks for updates on your own server only, so with an APK from GitHub you either put that same file on your server too (see [Hosting self-updates](#hosting-self-updates-on-your-own-couch-server)) or look for a new one yourself now and then.
2. Open the APK on your phone and allow installing from that app when Android asks.
3. Open Couch, enter your server address (for example `couch.example.org` or `http://192.168.1.50`), then enter your household code.

You can also install from a computer with USB debugging turned on:

```sh
adb install -r app-release.apk
```

### iPhone and iPad

There is no separate iOS app. Open your Couch address in Safari, tap Share, then tap Add to Home Screen.

## Putting Couch on an Android TV

Install the same APK on Android TV or Google TV. It appears on the TV home screen, plays with the TV's own video chip (Android's software decoders only on a device without one), and automatically switches to `/t56/` if the TV's Android System WebView is older than Chromium 105.

**With Downloader (no computer needed):**

1. Install **Downloader** from the Play Store on your TV.
2. If you host the APK on your own Couch server (see below), enter `couch.example.org/tv.apk` in Downloader, or enter the APK link from GitHub Releases.
3. Choose Install and allow Downloader to install apps if Android TV asks.
4. Open Couch, enter your server address, and enter your household code.

**Over the network with ADB:**

Turn on **Developer options -> Network debugging** on the TV, then run:

```sh
adb connect <TV_IP>:5555
adb install -r app-release.apk
```

## Putting Couch on a Samsung TV

The Samsung TV app (`apps/tizen/`) is made for Samsung Smart TVs running Tizen 4.0 (2018) and newer. So far it has run in Chromium 56 with a pretend Samsung player, not on a real TV. It holds only the icon, configuration, first-run address screen and offline screen. On every launch it loads the Couch page and Samsung AVPlay player fresh from `<your-address>/t56/`.

First, enable Tizen CORS on your Couch server by setting `COUCH_CORS_ORIGINS=tizen` in `.env` and running `docker compose up -d` (or in your systemd drop-in, and `sudo systemctl restart couch`). Keep `tizen` off if you do not use the Samsung TV app: on some TV models the built-in browser shares the packaged WebView user agent, though device tokens are still required for every authenticated call.

Turn on **Developer mode** on the TV: open **Apps**, press `12345` on the remote, turn **Developer mode** on, enter your computer's IP address, choose **OK**, and restart the TV by holding the Power button.

### 2018–2021 Samsung TVs (Tizen 4.0 to 6.0)

Build, check and install with the scripts in `apps/tizen/`. They work through Docker on a computer with an Intel or AMD processor (`amd64`), because Samsung's tools exist for nothing else. `check.sh` and `install.sh` also use Python 3 on the computer itself, with its `cryptography` package (`sudo apt install python3-cryptography`):

```sh
cd apps/tizen
./build.sh
./check.sh out/couch.wgt
./install.sh <TV_IP>:26101
```

To skip typing the server address on the TV, bake your server address in when building:

```sh
COUCH_DEFAULT_SERVER=https://couch.example.org ./build.sh
```

The first build creates your author certificate in `~/.config/couch/tizen/` (override with `COUCH_TIZEN_CERT_DIR`). **Back up this folder.** Samsung TVs refuse to install a newer `.wgt` over an existing one unless it is signed with the same author certificate.

**When the TV cannot reach Couch over `https://`:** these older TVs know fewer makers of certificates than a browser does, and an app cannot ask to go on anyway. Give the TV the plain address of your server at home (for example `http://192.168.1.50`) and add that address to `COUCH_HOSTS` in `.env`, so that Couch answers there too.

### 2023+ (and some 2022) Samsung TVs

Newer Samsung TVs reject the public Tizen distributor certificate and require a Samsung Distributor certificate tied to the TV's DUID:

1. Install **Tizen Studio** with **TV Extensions** and **Samsung Certificate Extension**.
2. Connect the TV in **Device Manager -> Remote Device Manager** (`<TV_IP>:26101`) and choose **Permit to install applications**.
3. In **Certificate Manager -> + -> Samsung -> TV**, sign in with a Samsung account and create an Author certificate and a Public Distributor certificate that includes your TV's DUID.
4. Package and install with the CLI:

```sh
tizen build-web -- ./apps/tizen
tizen package -t wgt -s <profile-name> -- ./apps/tizen/.buildResult
tizen install -t <TV_TARGET_NAME> -n Couch.wgt -- ./apps/tizen/.buildResult
```

## How updates work

- **The page itself (browser, Android and Samsung TV)**: Couch checks `version.json` on start, every 30 minutes, after returning from 10 minutes or more away, and when closing the player. When a newer build is live, it reloads quietly after 60 seconds without input or when hidden — never while playing, waiting, typing or inside a menu — and puts you back on the same profile and card. You can also check manually on your profile settings page. On Android phones, the app also syncs `files.json` in the background so the cached offline copy stays current.
- **The Samsung TV app**: because `t56/js/tizen.js`, `t56/js/app.js` and `t56/css/app.css` load from your server on every launch, updating your Couch server updates the TV automatically. You only need to reinstall `couch.wgt` if `config.xml`, `icon.png`, `index.html` or `loader.js` changes.
- **The Android app**: checks `<your-address>/app/android.json` on open (at most once every 10 minutes) and every 6 hours while open, strictly on your configured server's origin. Before installing, it checks exact file size, SHA-256 digest, package name, strictly higher `versionCode`, and identical signing certificate. On Android 12 and newer, Android TV installs quietly when nothing is playing, and phones install quietly after 30 minutes idle in the background. Older Android versions ask on open, never during playback; a no keeps that one version quiet for a week.

## Building and signing the Android app yourself

No local Java or Android SDK is required. `./apps/android/build-apk.sh` builds inside a pinned Docker image limited to 3 GB RAM and 3 CPUs. It needs a computer with an Intel or AMD processor (`amd64`): Google's build tools do not run on ARM.

### Debug APK (for quick testing)

```sh
./apps/android/build-apk.sh
```

This writes `apps/android/app/build/outputs/apk/debug/app-debug.apk`. Every debug build is signed with a new throwaway key, so remove the previous debug app from the device before you install the next one.

### Signed release APK

Create one signing keystore outside the repository and back it up safely (every future update must use the same key and package ID):

```sh
mkdir -p ~/couch-keys && chmod 700 ~/couch-keys
docker run --rm -it --user "$(id -u):$(id -g)" -v ~/couch-keys:/keys eclipse-temurin:17.0.14_7-jdk-jammy \
  keytool -genkeypair -v -keystore /keys/couch-release.jks -storetype PKCS12 \
  -keyalg RSA -keysize 4096 -validity 10000 -alias couch
chmod 600 ~/couch-keys/couch-release.jks
```

Build a minified, signed release APK, increasing `COUCH_VERSION_CODE` on every release:

```sh
COUCH_APP_ID=org.example.couch \
COUCH_DEFAULT_SERVER=https://couch.example.org \
COUCH_VERSION_CODE=1 \
COUCH_VERSION_NAME=0.1 \
COUCH_KEYSTORE=~/couch-keys/couch-release.jks \
COUCH_KEYSTORE_PASSWORD='your-keystore-password' \
COUCH_KEY_ALIAS=couch \
./apps/android/build-apk.sh
```

`COUCH_APP_ID` defaults to `org.couch.shell`; using your own package ID binds your builds to your own signing key. `COUCH_DEFAULT_SERVER` is optional and must be an `https://` address, or an `http://` address at home; omit it if you want the app to ask for the address on first start. The signed APK is written to `apps/android/app/build/outputs/apk/release/app-release.apk`.

### Hosting self-updates on your own Couch server

Publish the APK, download page (`/app/`), short TV link (`/tv.apk`) and manifest (`/app/android.json`) into a folder. The script needs Python 3 and nothing else, and works on every kind of machine:

```sh
./apps/android/scripts/write-manifest.sh \
  apps/android/app/build/outputs/apk/release/app-release.apk \
  ./web-app-dist
```

An APK from GitHub Releases goes the same way: put the file you downloaded in place of the first path. Do that again with every new version, and the devices fetch it from your server.

If you installed Couch by hand, pass your web root (`/usr/local/share/couch/site`) directly instead of `./web-app-dist`, and put `sudo` in front, because that folder belongs to root.

If you run Couch with Docker, hand the folder over to `web` in `compose.override.yaml` ([one file for everything you add](install.md#3-fill-in-env)):

```yaml
services:
  web:
    volumes:
      - ./web-app-dist/app:/srv/couch/app:ro
```

Then run `docker compose up -d` once; after that every new APK you publish into the folder is there at once. Opening `https://couch.example.org/app/` shows the download page, `couch.example.org/tv.apk` downloads the latest APK for Android TV, and already-installed Android apps check `/app/android.json` automatically.
