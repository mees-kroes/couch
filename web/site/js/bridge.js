// Single entry point to CouchPlayer (couch-player.js is shared with the native apps).
// The app never touches a <video> element directly: all playback, abilities and shell controls go through here.
import './couch-player.js';

let cachedPlayer = null;
let cachedBridge = null;
const abilitiesCache = new WeakMap();
const livePlayableCache = new WeakMap();
const keySubscribers = new Set();
const keptSubscribers = new Set();
const onlineSubscribers = new Set();
const keyboardSubscribers = new Set();
let boundPlayer = null;
let unbindShell = [];
let screenTurned = false;
let webFullscreenOwned = false;
let webOrientationOwned = false;

function bindKeys(player) {
  if (boundPlayer === player) return;
  for (const off of unbindShell) off?.();
  unbindShell = [];
  boundPlayer = player;
  if (player && typeof player.on === 'function') {
    unbindShell = [
      player.on('key', (payload) => { for (const fn of [...keySubscribers]) fn(payload); }),
      player.on('kept', (payload) => { for (const fn of [...keptSubscribers]) fn(payload); }),
      player.on('online', (payload) => { for (const fn of [...onlineSubscribers]) fn(payload); }),
      player.on('keyboard', (payload) => { for (const fn of [...keyboardSubscribers]) fn(payload); }),
    ];
  }
}

export function getPlayer() {
  if (globalThis.CouchPlayer) {
    bindKeys(globalThis.CouchPlayer);
    return globalThis.CouchPlayer;
  }
  const bridge = globalThis.CouchBridge;
  if (!bridge || typeof bridge.connect !== 'function') return null;
  if (!cachedPlayer || cachedBridge !== bridge) {
    cachedBridge = bridge;
    cachedPlayer = bridge.connect();
  }
  bindKeys(cachedPlayer);
  return cachedPlayer;
}

export function resetBridge() {
  for (const off of unbindShell) off?.();
  unbindShell = [];
  boundPlayer = null;
  cachedPlayer = null;
  cachedBridge = null;
  screenTurned = false;
  webFullscreenOwned = false;
  webOrientationOwned = false;
}

export const isShell = () => {
  const player = getPlayer();
  return Boolean(player && player.platform && player.platform !== 'web');
};

// App 0.7 and those before it are wrong about themselves: the pictures of a DVD ('vobsub') stop the film, and two kinds that
// do show are not in their list.
const LAST_APP_WRONG_ABOUT_WORDS = 8;
const OLD_APP_SHOWS = ['srt', 'ass', 'vtt', 'pgs', 'dvbsub'];
function insideSubtitles(player, says) {
  if (player.platform === 'web' || !Array.isArray(says)) return [];
  const isOldApp = player.platform === 'android' && (androidAbout()?.code ?? 0) <= LAST_APP_WRONG_ABOUT_WORDS;
  return isOldApp && says.includes('vobsub') ? [...OLD_APP_SHOWS] : [...says];
}

// The Android player lists every subtitle in a file, also those it cannot show. Samsung's leaves them out, so its places are
// not those in the file.
export const countsHiddenSubtitles = () => getPlayer()?.platform === 'android';

// Probes once per player and remembers it. In a browser inside_subtitles is always [].
// In a shell without abilities(), returns null so nothing is sent.
export function deviceAbilities() {
  const player = getPlayer();
  if (!player) return null;
  if (abilitiesCache.has(player)) return abilitiesCache.get(player);
  if (player.platform === 'android' && globalThis.CouchAndroid && typeof globalThis.CouchAndroid.abilities !== 'function') {
    abilitiesCache.set(player, null);
    return null;
  }
  if (typeof player.abilities !== 'function') {
    abilitiesCache.set(player, null);
    return null;
  }
  let raw = null;
  try { raw = player.abilities(); } catch { raw = null; }
  if (!raw || typeof raw !== 'object') {
    abilitiesCache.set(player, null);
    return null;
  }
  const result = {
    containers: Array.isArray(raw.containers) ? [...raw.containers] : [],
    video: Array.isArray(raw.video) ? [...raw.video] : [],
    audio: Array.isArray(raw.audio) ? [...raw.audio] : [],
    inside_subtitles: insideSubtitles(player, raw.inside_subtitles),
    hdr: Boolean(raw.hdr),
    height: Number.isFinite(raw.height) && raw.height > 0 ? Math.max(1080, Math.round(raw.height)) : 1080,
  };
  // Some TVs refuse a file with more tracks than this in it.
  if (Number.isInteger(raw.tracks) && raw.tracks > 0) result.tracks = raw.tracks;
  abilitiesCache.set(player, result);
  return result;
}

// Whether live TV can play here at all. The TVs and the apps play channels themselves; a browser says it for itself.
export function canPlayLive() {
  const player = getPlayer();
  if (!player) return false;
  if (livePlayableCache.has(player)) return livePlayableCache.get(player);
  let ok = true;
  if (typeof player.canPlayLive === 'function') {
    try { ok = Boolean(player.canPlayLive()); } catch { ok = false; }
  }
  livePlayableCache.set(player, ok);
  return ok;
}

export function exitShell() {
  const player = getPlayer();
  if (player && typeof player.exit === 'function') player.exit();
}

// Accepts only absolute http: or https: addresses for film, channel and download playback.
export function safePlayUrl(address) {
  if (typeof address !== 'string') return null;
  const trimmed = address.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.href : null;
  } catch {
    return null;
  }
}

// Outside of the page a picture needs its whole address.
function wholeAddress(address) {
  if (!address) return undefined;
  try { return safePlayUrl(new URL(address, globalThis.location?.href).href) ?? undefined; } catch { return undefined; }
}

function safeKeptKey(key) {
  return typeof key === 'string' && key.trim() ? key.trim() : null;
}

function keptPicture(address) {
  const full = wholeAddress(address);
  if (full) return full;
  return typeof address === 'string' && address.startsWith('/kept/') ? address : undefined;
}

export function loadInPlayer(player, opts) {
  if (!player || typeof player.load !== 'function') return false;
  const kept = safeKeptKey(opts?.kept);
  if (kept) {
    const payload = { ...opts, kept, picture: keptPicture(opts.picture) };
    delete payload.url;
    player.load(payload);
    return true;
  }
  const safe = safePlayUrl(opts?.url);
  if (!safe) return false;
  player.load({ ...opts, url: safe, picture: wholeAddress(opts.picture) });
  return true;
}

export function canSwapInPlayer(player = getPlayer()) {
  if (!player || typeof player.canSwap !== 'function' || typeof player.warm !== 'function' || typeof player.swap !== 'function') return false;
  try { return Boolean(player.canSwap()); } catch { return false; }
}

export function warmInPlayer(player, opts) {
  if (!canSwapInPlayer(player)) return false;
  if (opts == null) {
    player.warm(null);
    return true;
  }
  const kept = safeKeptKey(opts.kept);
  if (kept) {
    player.warm({ kept, startTime: Math.max(0, Number(opts.startTime) || 0) });
    return true;
  }
  const safe = safePlayUrl(opts.url);
  if (!safe) return false;
  const payload = { url: safe, startTime: Math.max(0, Number(opts.startTime) || 0) };
  if (opts.bytes) payload.bytes = opts.bytes;
  if (opts.seconds) payload.seconds = opts.seconds;
  player.warm(payload);
  return true;
}

export function swapInPlayer(player, opts) {
  if (!canSwapInPlayer(player)) return false;
  const kept = safeKeptKey(opts?.kept);
  if (kept) {
    const payload = { ...opts, kept, picture: keptPicture(opts.picture) };
    delete payload.url;
    player.swap(payload);
    return true;
  }
  const safe = safePlayUrl(opts?.url);
  if (!safe) return false;
  player.swap({ ...opts, url: safe, picture: wholeAddress(opts.picture) });
  return true;
}

// Other words for what is playing already: a channel that goes on with its next programme.
export function describeInPlayer(player, words) {
  if (typeof player?.describe === 'function') player.describe({ ...words, picture: wholeAddress(words.picture) });
}

// Inside our Android app, hand downloads to CouchPlayer.download(url, name) when it exists.
export function downloadInShell(url, name) {
  const safe = safePlayUrl(url);
  if (!safe) return false;
  const player = getPlayer();
  if (player && typeof player.download === 'function') {
    player.download(safe, name);
    return true;
  }
  if (globalThis.CouchAndroid && typeof globalThis.CouchAndroid.download === 'function') {
    globalThis.CouchAndroid.download(safe, name);
    return true;
  }
  return false;
}

// While a native shell plays, everything behind the controls is transparent so hardware video shows through.
export function setVideoBackdrop(active) {
  const on = Boolean(active && isShell());
  if (typeof document === 'undefined') return;
  document.documentElement?.classList?.toggle('has-video', on);
  document.body?.classList?.toggle('has-video', on);
}

export function onShellKey(fn) {
  keySubscribers.add(fn);
  getPlayer();
  return () => keySubscribers.delete(fn);
}

// Keep on phone (Android app 0.6+, window.CouchAndroid).
export function appCanKeep() {
  const android = globalThis.CouchAndroid;
  if (android && typeof android.canKeep === 'function') {
    try { return Boolean(android.canKeep()); } catch { return false; }
  }
  const player = globalThis.CouchPlayer;
  if (player && typeof player.canKeep === 'function') {
    try { return Boolean(player.canKeep()); } catch { return false; }
  }
  return false;
}

export function appKept() {
  const android = globalThis.CouchAndroid;
  let raw = null;
  if (android && typeof android.kept === 'function') {
    try { raw = android.kept(); } catch { raw = null; }
  } else {
    const player = globalThis.CouchPlayer;
    if (player && typeof player.kept === 'function') {
      try { raw = player.kept(); } catch { raw = null; }
    }
  }
  if (!raw) return [];
  try {
    const list = typeof raw === 'string' ? JSON.parse(raw) : raw;
    return Array.isArray(list) ? list : [];
  } catch {
    return [];
  }
}

export function appKeep(item) {
  if (!item || typeof item !== 'object') return false;
  const android = globalThis.CouchAndroid;
  if (android && typeof android.keep === 'function') return android.keep(JSON.stringify(item)) !== false;
  const player = globalThis.CouchPlayer;
  if (player && typeof player.keep === 'function') return player.keep(item) !== false;
  return false;
}

export function appKeepStop(key) {
  if (!key) return false;
  const android = globalThis.CouchAndroid;
  if (android && typeof android.keepStop === 'function') {
    android.keepStop(String(key));
    return true;
  }
  const player = globalThis.CouchPlayer;
  if (player && typeof player.keepStop === 'function') {
    player.keepStop(String(key));
    return true;
  }
  return false;
}

export function appKeepRemove(key) {
  if (!key) return false;
  const android = globalThis.CouchAndroid;
  if (android && typeof android.keepRemove === 'function') {
    android.keepRemove(String(key));
    return true;
  }
  const player = globalThis.CouchPlayer;
  if (player && typeof player.keepRemove === 'function') {
    player.keepRemove(String(key));
    return true;
  }
  return false;
}

export function appKeepNow(key) {
  if (!key) return false;
  const android = globalThis.CouchAndroid;
  if (android && typeof android.keepNow === 'function') {
    android.keepNow(String(key));
    return true;
  }
  const player = globalThis.CouchPlayer;
  if (player && typeof player.keepNow === 'function') {
    player.keepNow(String(key));
    return true;
  }
  return false;
}

export function appOnline() {
  const android = globalThis.CouchAndroid;
  if (android && typeof android.online === 'function') {
    try { return Boolean(android.online()); } catch { return true; }
  }
  const player = globalThis.CouchPlayer;
  if (player && typeof player.online === 'function') {
    try { return Boolean(player.online()); } catch { return true; }
  }
  if (typeof navigator !== 'undefined' && navigator.onLine === false) return false;
  return true;
}

export function onKeptEvent(fn) {
  keptSubscribers.add(fn);
  getPlayer();
  return () => keptSubscribers.delete(fn);
}

export function onOnlineEvent(fn) {
  onlineSubscribers.add(fn);
  getPlayer();
  return () => onlineSubscribers.delete(fn);
}

export function onKeyboard(fn) {
  keyboardSubscribers.add(fn);
  getPlayer();
  return () => keyboardSubscribers.delete(fn);
}

// Android shell update info: CouchAndroid.about() -> { update_waiting, updates_allowed } (object or JSON string).
export function androidAbout() {
  const android = globalThis.CouchAndroid;
  if (!android || typeof android.about !== 'function') return null;
  try {
    const raw = android.about();
    const parsed = typeof raw === 'string' ? JSON.parse(raw) : raw;
    if (!parsed || typeof parsed !== 'object') return null;
    const waiting = typeof parsed.update_waiting === 'string' && parsed.update_waiting.trim()
      ? parsed.update_waiting.trim()
      : null;
    return {
      version: typeof parsed.app_version === 'string' && /^\d+(\.\d+)*$/.test(parsed.app_version) ? parsed.app_version : null,
      code: Number.isInteger(parsed.version_code) ? parsed.version_code : null,
      updateWaiting: waiting,
      updatesAllowed: parsed.updates_allowed === true,
    };
  } catch {
    return null;
  }
}

function lockWebLandscape() {
  const orientation = globalThis.screen?.orientation;
  if (typeof orientation?.lock !== 'function') return;
  try {
    const req = orientation.lock('landscape');
    webOrientationOwned = true;
    if (req && typeof req.then === 'function') {
      req.then(
        () => {
          if (!screenTurned && webOrientationOwned) {
            webOrientationOwned = false;
            try { globalThis.screen?.orientation?.unlock?.(); } catch { /* ignore */ }
          }
        },
        () => { webOrientationOwned = false; },
      );
    }
  } catch {
    webOrientationOwned = false;
  }
}

function leaveWebFullscreen() {
  if (webOrientationOwned) {
    webOrientationOwned = false;
    try { globalThis.screen?.orientation?.unlock?.(); } catch { /* ignore */ }
  }
  if (!webFullscreenOwned) return;
  webFullscreenOwned = false;
  const doc = globalThis.document;
  if (!doc || typeof doc.exitFullscreen !== 'function') return;
  if (doc.fullscreenElement === null) return;
  try {
    const res = doc.exitFullscreen();
    if (res && typeof res.catch === 'function') res.catch(() => {});
  } catch { /* ignore */ }
}

// Turns the phone sideways while watching and turns it back on leaving. Silent when unsupported or refused.
export function turnScreen(on) {
  const want = Boolean(on);
  if (want === screenTurned) return;
  screenTurned = want;
  if (globalThis.CouchAndroid || isShell()) {
    if (typeof globalThis.CouchAndroid?.turn === 'function') {
      try { globalThis.CouchAndroid.turn(want); } catch { /* ignore */ }
    }
    return;
  }
  if (!want) {
    leaveWebFullscreen();
    return;
  }
  const root = globalThis.document?.documentElement;
  if (typeof root?.requestFullscreen !== 'function') return;
  try {
    const req = root.requestFullscreen();
    webFullscreenOwned = true;
    if (req && typeof req.then === 'function') {
      req.then(
        () => {
          if (!screenTurned) { leaveWebFullscreen(); return; }
          lockWebLandscape();
        },
        () => { webFullscreenOwned = false; },
      );
    } else {
      lockWebLandscape();
    }
  } catch {
    webFullscreenOwned = false;
  }
}

// The version of the app around the page, or null in a browser. Everything is 0.something until Couch is out in the
// open; the first apps already called themselves 1.0 to 1.5.
const LAST_EARLY_APP = 6;
export function appVersion() {
  const about = androidAbout();
  if (!about?.version) return null;
  return about.code !== null && about.code <= LAST_EARLY_APP ? about.version.replace(/^1\./, '0.') : about.version;
}

const APP_LOOK_MS = 60 * 1000;

// Lets the app around the page look for a newer app. tell("coming") while it is fetched, and then resolves to
// "ready" (Android asks whether it may be installed), "newest" or "failed". Null when there is no such app.
export function lookForApp(tell) {
  const android = globalThis.CouchAndroid;
  const player = typeof android?.lookForUpdate === 'function' ? getPlayer() : null;
  if (!player?.on) return Promise.resolve(null);
  return new Promise((resolve) => {
    let off = null;
    let timer = null;
    const end = (state) => { clearTimeout(timer); off?.(); resolve(state); };
    timer = setTimeout(end, APP_LOOK_MS, 'failed');
    off = player.on('update', ({ state } = {}) => {
      if (state === 'coming') tell(state);
      else end(state === 'ready' || state === 'newest' ? state : 'failed');
    });
    android.lookForUpdate();
  });
}
