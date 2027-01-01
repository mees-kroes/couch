# Couch for Samsung TV (Tizen 4.0 and up)

Small packaged Tizen Web Application loader for Samsung Smart TVs running **Tizen 4.0 (2018, Chromium M56)** and newer. Tried in Chromium 56 with a pretend Samsung player, not on a real TV yet.

## Why Almost Nothing Lives in This Package

Samsung TVs cannot self-update an installed `.wgt` package. Everything that may ever change is therefore served live from `<server>/t56/` on every launch (**the server's version always wins**):

- **Served from `<server>/t56/`** (updates automatically without reinstalling):
  - `t56/js/tizen.js`: Samsung AVPlay playback adapter (`webapis.avplay`), per-year `abilities()`, remote key registration/routing, multitasking hide/resume handling, and the latest offline screen words & styles.
  - `t56/css/app.css` and `t56/js/app.js`: the entire Couch web app for Chromium 56+, plus static Figtree weights 400–700.
- **Kept in the `.wgt` package** (immutable shell):
  - `config.xml` and `icon.png`.
  - `index.html`, `loader.js`, and two small Latin Figtree `.woff2` weights (400 & 600) for the first-run address screen before any server has been reached.
  - `loader.js` caches the last working offline words & styles pushed by `t56/js/tizen.js` in `localStorage` so the offline screen stays up to date even without a network.
  - `window.CouchShell.about()` reports `{ platform: 'tizen', model, tizen, package_version }` via `webapis.productinfo`, `tizen.systeminfo`, and `tizen.application`.

### What Still Needs a New `.wgt` Package

**Only** changes to:
- `config.xml` (for example new Tizen privileges or a new app/package ID),
- `icon.png` (a new TV home-screen icon), or
- `index.html` / `loader.js` itself.

**Nothing else** requires reinstalling on the TV.

## Privileges Declared in `config.xml`

Only **Public**-level privileges are used (no Samsung Partner group needed):

| Privilege | Purpose | Official Samsung Reference |
|---|---|---|
| `http://tizen.org/privilege/internet` | Load `<address>/t56/*`, API responses, artwork, and streams | [Configuring Web Applications](https://developer.samsung.com/smarttv/develop/guides/fundamentals/configuring-tv-applications.html) |
| `http://tizen.org/privilege/tv.inputdevice` | Register remote media, caption, and Exit keys | [Remote Control](https://developer.samsung.com/smarttv/develop/guides/user-interaction/remote-control.html) |
| `http://tizen.org/privilege/download` | Download external subtitle files to `wgt-private-tmp` for AVPlay | [Subtitles](https://developer.samsung.com/smarttv/develop/guides/multimedia/subtitles.html) |
| `http://developer.samsung.com/privilege/productinfo` | Model name (`about()`), panel resolution (`abilities()`), and `SET_MODE_4K` | [4K 8K UHD Video](https://developer.samsung.com/smarttv/develop/guides/multimedia/4k-8k-uhd-video.html) |
| `http://developer.samsung.com/privilege/network.public` | Check gateway status when resuming from multitasking | [Multitasking](https://developer.samsung.com/smarttv/develop/guides/fundamentals/multitasking.html) |

> **Note on AVPlay privilege**: Per Samsung's [Playback Using AVPlay](https://developer.samsung.com/smarttv/develop/guides/multimedia/media-playback/using-avplay.html) guide, `http://developer.samsung.com/privilege/avplay` is deprecated and unused since 2015 models, so it is intentionally omitted.

---

## Build, Check, and Install (2018–2021 TVs in Developer Mode)

All build and install tools run inside a small Docker container (`couch-tizen-tools:1`, built from official Tizen Studio packages). The TV must have **Developer mode** turned on (**Apps** -> enter `12345` on the remote -> **Developer mode: On** -> set Host PC IP -> **OK** -> reboot the TV by holding Power).

Run all commands below from the top `apps/` folder:

```sh
# 1. Build and sign tizen/out/couch.wgt (without an address the TV asks for it once)
COUCH_DEFAULT_SERVER=https://couch.example.org ./tizen/build.sh

# 2. Verify config.xml, file coverage, digests, signatures, and no cert leaks
./tizen/check.sh tizen/out/couch.wgt

# 3. Install over an address or SSH tunnel (use --dry to preview)
./tizen/install.sh 127.0.0.1:<port>
```

### Server Addresses and Default Server

Without a default the TV asks for the address of your Couch server on its first start and remembers it:

- An address typed with `https://` is used as typed, and so is `http://` with a port. `http://` without a port tries `https://` first.
- A bare public name (such as `couch.example.org`) tries `https://` only and never silently falls back to `http://`.
- A bare home address (IPv4 in `10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `127/8`, `100.64/10`; IPv6 `::1`, `fc00::/7`, `fe80::/10`; a single-label name; or a name ending in `.local`, `.lan`, `.home`, `.internal`, or `.home.arpa`) tries `https://` first and then `http://`.

For your own household you can build the address in, so nobody has to type it. `COUCH_DEFAULT_SERVER` must include `https://` (or `http://` for a home address only); bare names and `http://` for public addresses stop the build. Run from the top `apps/` folder:

```sh
COUCH_DEFAULT_SERVER=https://couch.example.org ./tizen/build.sh
```

It ends up in one place, `DEFAULT_SERVER_URL` in the packaged `loader.js`. The address screen then only appears when the server cannot be reached and somebody chooses **Change address** (or opens the server settings).

### Author Certificate (Keep It Safe)

On the first run, `./tizen/build.sh` creates an author certificate and a random password in `~/.config/couch/tizen/` (directory mode `700`, files `600`), inside a `--network none` container. The password is never printed or placed in the `.wgt`.

**Back up `~/.config/couch/tizen/`.** Tizen checks that every update to `CouchTV001.Couch` is signed with the same author certificate. Without the original author certificate, a later `.wgt` cannot be installed over the first without uninstalling the app first.

### Newer Samsung TVs (2023+ and Some 2022 Models)

2018–2021 TVs (such as Tizen 4.0) in Developer Mode accept packages signed with the public Tizen distributor certificate plus your own author certificate (what `./tizen/build.sh` uses).

Newer Samsung TVs (2023 and later, and some 2022 models) reject the public Tizen distributor certificate and require a **Samsung Distributor certificate tied to the TV's DUID**. For those TVs, use the official Samsung Tizen Studio option below.

---

## Alternative: Official Samsung Tizen Studio (Required for 2023+ TVs)

Samsung does not support installing `.wgt` packages via USB. Official docs: [TV Device](https://developer.samsung.com/smarttv/develop/getting-started/using-sdk/tv-device.html), [Creating Certificates](https://developer.samsung.com/smarttv/develop/getting-started/setting-up-sdk/creating-certificates.html), [CLI](https://developer.samsung.com/smarttv/develop/getting-started/using-sdk/command-line-interface.html).

1. Install **Tizen Studio** with **TV Extensions** and **Samsung Certificate Extension** via Package Manager.
2. Connect the TV in **Device Manager -> Remote Device Manager** (`<TV_IP>:26101`) and choose **Permit to install applications**.
3. In **Certificate Manager -> + -> Samsung -> TV**, sign in with a Samsung account and create an Author certificate plus a **Public** Distributor certificate that includes your TV's **DUID**.
4. Package and install with the CLI (run from the top `apps/` folder):
   ```sh
   tizen build-web -- ./tizen
   tizen package -t wgt -s <profile-name> -- ./tizen/.buildResult
   tizen install -t <TV_TARGET_NAME> -n Couch.wgt -- ./tizen/.buildResult
   ```
