// Checks version.json quietly and reloads the page at the first calm moment when a new build is live.
// Never interrupts playback, waiting, open dialogs/menus, or typing; never reloads twice for the same build.
import { baseUrl } from './source.js';
import { store } from './store.js';
import { RELEASE } from './version.js';

const CHECK_EVERY_MS = 30 * 60 * 1000;
const AWAY_CHECK_MS = 10 * 60 * 1000;
const CALM_MS = 60 * 1000;
const BUSY_RETRY_MS = 5 * 1000;
const RESUME_MAX_AGE_MS = 2 * 60 * 1000;

const RELOADED_KEY = 'couch-fresh-reloaded';
const RESUME_KEY = 'couch-fresh-resume';

function readSession(key) {
  try {
    return typeof sessionStorage !== 'undefined' ? sessionStorage.getItem(key) : null;
  } catch {
    return null;
  }
}

function writeSession(key, value) {
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.setItem(key, String(value));
    return true;
  } catch {
    return false;
  }
}

function removeSession(key) {
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.removeItem(key);
  } catch { /* ignore */ }
}

export function versionUrl() {
  const base = baseUrl();
  if (base) return `${base}/version.json`;
  const href = typeof location !== 'undefined' && /^https?:/i.test(location.href || '') ? location.href : '';
  return href ? new URL('version.json', href).href : 'version.json';
}

export const fetchBuild = async () => (await fetchVersion())?.build ?? null;

// What is live now: { build, release }, or null without an answer. An older server does not know `release`.
export async function fetchVersion() {
  if (typeof fetch !== 'function') return null;
  const url = versionUrl();
  if (!url) return null;
  const sep = url.includes('?') ? '&' : '?';
  const busted = `${url}${sep}_=${Date.now()}`;
  let res;
  try {
    res = await fetch(busted, { cache: 'no-store' });
  } catch {
    try {
      res = await fetch(busted);
    } catch {
      return null;
    }
  }
  if (!res || !res.ok) return null;
  let data;
  try {
    data = await res.json();
  } catch {
    return null;
  }
  const build = typeof data?.build === 'string' ? data.build.trim() : '';
  return build ? { build, release: data.release > 0 ? data.release : null } : null;
}

function makeTimeout(fn, ms) {
  const clear = globalThis.clearTimeout;
  const id = globalThis.setTimeout(fn, ms);
  return () => { try { clear(id); } catch { /* ignore */ } };
}

function makeInterval(fn, ms) {
  const clear = globalThis.clearInterval;
  const id = globalThis.setInterval(fn, ms);
  return () => { try { clear(id); } catch { /* ignore */ } };
}

export function createFresh({ reload = () => globalThis.location?.reload?.() } = {}) {
  let app = null;
  let started = false;
  let disabled = false;
  let initialBuild = null;
  let pendingBuild = null;
  let checking = false;
  let reloadedInMem = null;
  let lastPressAt = Date.now();
  let hiddenAt = null;
  let hiddenHandledAt = null;
  let periodicTimer = null;
  let calmTimer = null;
  let visHandler = null;
  let reloadFn = reload;

  function clearTimers() {
    periodicTimer?.();
    periodicTimer = null;
    calmTimer?.();
    calmTimer = null;
  }

  function alreadyReloaded(build) {
    if (!build) return true;
    if (reloadedInMem === build) return true;
    return readSession(RELOADED_KEY) === build;
  }

  function isTyping() {
    try {
      if (app?.isConnecting && store.code?.length > 0) return true;
      const active = typeof document !== 'undefined' ? document.activeElement : null;
      if (active && active.isConnected && active.matches?.('input, select, textarea')) return true;
      if (app?.view === 'tv' && app?.here?.route?.name === 'search' && !app?.ui?.isDeep) return true;
    } catch { /* ignore */ }
    return false;
  }

  function isBusy() {
    if (!app) return false;
    const ui = app.ui;
    if (ui?.player) return true;
    if (ui?.loading || ui?.waiting || ui?.cancelDownload) return true;
    if (ui?.ask || ui?.focus?.open) return true;
    if (isTyping()) return true;
    return false;
  }

  function performReload({ wasOpening = null } = {}) {
    if (!pendingBuild || alreadyReloaded(pendingBuild)) return false;
    const targetBuild = pendingBuild;
    reloadedInMem = targetBuild;
    writeSession(RELOADED_KEY, targetBuild);
    try {
      const opening = wasOpening !== null ? wasOpening : Boolean(app?.isOpening);
      if (!opening && app) app.keep?.();
      if (!opening && store.profileId) {
        writeSession(RESUME_KEY, JSON.stringify({
          at: Date.now(),
          profileId: store.profileId,
          build: targetBuild,
        }));
      }
    } catch { /* ignore */ }
    clearTimers();
    try {
      reloadFn?.();
    } catch { /* ignore */ }
    return true;
  }

  function scheduleCalm() {
    calmTimer?.();
    calmTimer = null;
    if (!started || disabled || !pendingBuild || alreadyReloaded(pendingBuild)) return;
    const isHidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
    if (isHidden) {
      if (!isBusy()) performReload();
      return;
    }
    const elapsed = Date.now() - lastPressAt;
    const waitMs = elapsed >= CALM_MS ? 0 : CALM_MS - elapsed;
    calmTimer = makeTimeout(() => {
      calmTimer = null;
      if (!started || disabled || !pendingBuild || alreadyReloaded(pendingBuild)) return;
      if (isBusy()) {
        calmTimer = makeTimeout(() => { calmTimer = null; scheduleCalm(); }, BUSY_RETRY_MS);
        return;
      }
      if (Date.now() - lastPressAt >= CALM_MS || document.visibilityState === 'hidden') {
        performReload();
      } else {
        scheduleCalm();
      }
    }, waitMs);
  }

  async function check() {
    if (!started || disabled || checking) return null;
    checking = true;
    try {
      const build = await fetchBuild();
      if (!build) return null;
      if (initialBuild === null) {
        initialBuild = build;
        return build;
      }
      if (build !== initialBuild) {
        if (alreadyReloaded(build)) {
          pendingBuild = null;
          return build;
        }
        pendingBuild = build;
        scheduleCalm();
      }
      return build;
    } catch {
      return null;
    } finally {
      checking = false;
    }
  }

  return {
    start(appRef, { isDemo = false, reload: customReload = null } = {}) {
      this.reset();
      app = appRef;
      disabled = Boolean(isDemo);
      if (customReload) reloadFn = customReload;
      if (disabled) return;
      started = true;
      lastPressAt = Date.now();
      hiddenAt = null;
      visHandler = () => {
        if (!started || disabled) return;
        if (document.visibilityState === 'hidden') {
          if (hiddenHandledAt !== null && Date.now() - hiddenHandledAt < 50) return;
          hiddenAt = Date.now();
          if (pendingBuild && !alreadyReloaded(pendingBuild) && !isBusy()) {
            performReload();
          }
        } else if (document.visibilityState === 'visible') {
          hiddenHandledAt = null;
          const awayMs = hiddenAt !== null ? Date.now() - hiddenAt : 0;
          hiddenAt = null;
          if (awayMs >= AWAY_CHECK_MS) check();
          if (pendingBuild) scheduleCalm();
        }
      };
      document.addEventListener('visibilitychange', visHandler);
      periodicTimer = makeInterval(() => { check(); }, CHECK_EVERY_MS);
      check();
    },

    // Called from main.js BEFORE TV reopen() on visibilitychange -> hidden so we capture the active screen!
    onHidden() {
      if (!started || disabled) return false;
      const now = Date.now();
      hiddenAt = now;
      hiddenHandledAt = now;
      if (pendingBuild && !alreadyReloaded(pendingBuild) && !isBusy()) {
        return performReload({ wasOpening: Boolean(app?.isOpening) });
      }
      return false;
    },

    notePress() {
      lastPressAt = Date.now();
      if (pendingBuild) scheduleCalm();
    },

    onPlayerClose() {
      if (!started || disabled) return;
      check();
      if (pendingBuild) scheduleCalm();
    },

    check,

    // Somebody asks for it: "coming" when another version is live than the one that runs here, else "newest" or "failed".
    async look() {
      if (disabled) return 'newest';
      const live = await fetchVersion();
      if (!live) return 'failed';
      const isSame = live.release && RELEASE ? live.release === RELEASE : !initialBuild || live.build === initialBuild;
      if (isSame) return 'newest';
      pendingBuild = live.build;
      return 'coming';
    },

    // now: at once, also when this version was tried before. Otherwise at the first calm moment.
    go({ now = false } = {}) {
      if (!now) { scheduleCalm(); return; }
      reloadedInMem = null;
      removeSession(RELOADED_KEY);
      performReload();
    },

    build: () => initialBuild,
    pending: () => pendingBuild,
    isBusy,

    setReload(fn) { reloadFn = fn; },

    // Consumes a one-shot reload-resume marker written right before a calm self-update reload.
    consumeResume() {
      const raw = readSession(RESUME_KEY);
      if (!raw) return null;
      removeSession(RESUME_KEY);
      try {
        const parsed = JSON.parse(raw);
        if (!parsed || typeof parsed.profileId !== 'string' || !Number.isFinite(parsed.at)) return null;
        if (Date.now() - parsed.at > RESUME_MAX_AGE_MS) return null;
        return parsed;
      } catch {
        return null;
      }
    },

    reset() {
      clearTimers();
      if (visHandler && typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', visHandler);
      }
      visHandler = null;
      app = null;
      started = false;
      disabled = false;
      initialBuild = null;
      pendingBuild = null;
      checking = false;
      reloadedInMem = null;
      hiddenAt = null;
      hiddenHandledAt = null;
      lastPressAt = Date.now();
      reloadFn = reload;
    },
  };
}

export const fresh = createFresh();
