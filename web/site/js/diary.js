// Silent diagnostic diary + one-press "Something is wrong" button.
// Every call is isolated in try/catch and never slows down, breaks, or shows anything.
import { getPlayer } from './bridge.js';
import { button, el, icon } from './dom.js';
import { fresh } from './fresh.js';
import { keyFor, tr } from './language.js';
import { level } from './motion.js';
import { source } from './source.js';

const MEM_MAX = 300;
const STORE_RING_MAX = 60;
const OUTBOX_MAX = 200;
const BATCH_MAX = 100;
const BATCH_BYTES_MAX = 60 * 1024;
const ERROR_FLUSH_MS = 5000;
const PERIODIC_FLUSH_MS = 2 * 60 * 1000;
const BURST_MS = 400;
const SAVE_DEBOUNCE_MS = 250;

const STORAGE_KEY = 'couch-diary';
const ALIVE_KEY = 'couch-diary-alive';

const MEDIA_EXT_RE = /(?:[^\s/\\"'():]+\/)*[^\s/\\"'():]+\.(?:mkv|mp4|m3u8|m4v|ts|avi|mov|webm|srt|vtt|ass|ssa|sub)\b/gi;
const BEARER_RE = /\bBearer\s+[^\s,;]+/gi;
const LONG_TOKEN_RE = /\b(?:[a-f0-9]{24,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}(?:\.[A-Za-z0-9_-]+)?|(?=[A-Za-z0-9_-]*\d)(?=[A-Za-z0-9_-]*[A-Za-z])[A-Za-z0-9_-]{32,})\b/g;
const CODE_RE = /\b(?=[ABCDEFGHJKMNPQRSTUVWXYZ2-9\s-]{0,8}[2-9])[ABCDEFGHJKMNPQRSTUVWXYZ2-9]{4}[\s-]?[ABCDEFGHJKMNPQRSTUVWXYZ2-9]{4}\b/g;
const URL_RE = /(?:https?|wss?|rtsp|file):\/\/[^\s)"']+/gi;
const SECRET_RE = /\b(api_?key|token|password|secret|authorization)(["']?\s*[:=]\s*["']?)[^\s"',;&)}\]]+/gi;
const SAFE_FILE_ID_RE = /^[a-zA-Z0-9_.:#-]{1,64}$/;
const MEDIA_END_RE = /\.(?:mkv|mp4|m3u8|m4v|ts|avi|mov|webm|srt|vtt|ass|ssa|sub)$/i;

function utf8Bytes(str) {
  try {
    if (typeof TextEncoder !== 'undefined') return new TextEncoder().encode(str).length;
  } catch { /* fallback for Chromium 56 */ }
  try {
    return unescape(encodeURIComponent(str)).length;
  } catch {
    return str.length * 2;
  }
}

export function normalizeRoute(raw) {
  if (typeof raw !== 'string') return '/unknown';
  const trimmed = raw.trim();
  if (!trimmed) return '/unknown';
  if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed) || trimmed.startsWith('//')) return '/external';
  const path = trimmed.split(/[?#]/, 1)[0];
  if (!path.startsWith('/')) return '/unknown';
  if (path.startsWith('/img/')) return '/img/{size}';
  if (/^\/(?:t56\/)?lang\/[^/]+$/.test(path)) return '/lang/{code}';
  if (/^\/api\/play\/[^/]+\/(check|choose|reject|report)$/.test(path)) {
    return path.replace(/^\/api\/play\/[^/]+\//, '/api/play/{id}/');
  }
  if (/^\/api\/play\/[^/]+$/.test(path)) return '/api/play/{id}';
  if (/^\/api\/live\/[^/]+\/(play|saved|watched)$/.test(path)) {
    return path.replace(/^\/api\/live\/[^/]+\//, '/api/live/{id}/');
  }
  if (/^\/api\/live\/[^/]+$/.test(path)) return '/api/live/{id}';
  if (/^\/api\/(title|next|choice|saved|continue|subtitles|watched|dislike|row)\/[^/]+$/.test(path)) {
    return path.replace(/^(\/api\/(?:title|next|choice|saved|continue|subtitles|watched|dislike|row))\/[^/]+$/, '$1/{id}');
  }
  return path.slice(0, 80);
}

export function sanitizeText(value, maxLen = 300, { isStack = false } = {}) {
  if (value == null) return null;
  let text = String(value);
  if (!text) return '';
  text = text.replace(BEARER_RE, 'Bearer [redacted]');
  text = text.replace(URL_RE, (u) => {
    if (isStack) {
      const m = u.match(/\/((?:js|lang)\/[a-z0-9._-]+\.js(?::\d+(?::\d+)?)?)/i);
      if (m) return m[1];
    }
    return '[url]';
  });
  text = text.replace(/(\/api\/[^\s)"'?]*)\?[^\s)"']+/g, '$1');
  text = text.replace(SECRET_RE, '$1$2[redacted]');
  text = text.replace(MEDIA_EXT_RE, '[file]');
  text = text.replace(LONG_TOKEN_RE, '[redacted]');
  text = text.replace(CODE_RE, '[code]');
  if (text.length > maxLen) text = text.slice(0, maxLen);
  return text;
}

export function sanitizeFileId(file) {
  if (file == null) return null;
  const s = String(file).trim();
  if (!s || s.includes('/') || s.includes('\\') || s.includes('://')) return null;
  if (MEDIA_END_RE.test(s)) return null;
  if (!SAFE_FILE_ID_RE.test(s)) return null;
  return s;
}

function parseSystem(ua) {
  const tizen = ua.match(/Tizen\s+([\d.]+)/i);
  if (tizen) return `Tizen ${tizen[1]}`;
  const android = ua.match(/Android\s+([\d.]+)/i);
  if (android) return `Android ${android[1]}`;
  if (/Web0S|webOS/i.test(ua)) return 'webOS';
  if (/iPhone|iPad|iPod/i.test(ua)) return 'iOS';
  if (/Windows/i.test(ua)) return 'Windows';
  if (/Mac OS X|Macintosh/i.test(ua)) return 'macOS';
  if (/Linux/i.test(ua)) return 'Linux';
  return 'unknown';
}

function parseModel(ua, player) {
  if (typeof player?.model === 'string' && player.model.trim()) return player.model.trim().slice(0, 64);
  const samsung = ua.match(/\b(SAMSUNG|SM-[A-Z0-9]+|UE\d+[A-Z0-9]+|QE\d+[A-Z0-9]+|UN\d+[A-Z0-9]+)\b/i);
  if (samsung) return samsung[1];
  return null;
}

function parseBrowser(ua) {
  const edg = ua.match(/Edg\/(\d+)/);
  if (edg) return `Edge ${edg[1]}`;
  const chrome = ua.match(/Chrom(?:e|ium)\/(\d+)/i);
  if (chrome) return `Chrome ${chrome[1]}`;
  const ff = ua.match(/Firefox\/(\d+)/i);
  if (ff) return `Firefox ${ff[1]}`;
  const safari = ua.match(/Version\/(\d+).*Safari/i);
  if (safari) return `Safari ${safari[1]}`;
  return 'unknown';
}

function readLocal(key) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

function writeLocal(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch { /* private mode or quota */ }
}

function removeLocal(key) {
  try {
    localStorage.removeItem?.(key);
  } catch { /* ignore */ }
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

export function createDiary() {
  let app = null;
  let screenEl = null;
  let isDemo = false;
  let started = false;
  let currentScreen = 'opening';
  let ring = [];
  let outbox = [];
  let pendingTrouble = null;
  let seq = 0;

  let errorFlushTimer = null;
  let periodicTimer = null;
  let saveTimer = null;
  let burstTimer = null;
  let burstKey = null;
  let burstAt = 0;
  let flushing = false;
  let flushPending = false;
  let clearEpoch = 0;
  let lastLeaveFlushAt = 0;
  let listeners = [];
  let unsubStatus = null;

  function pushTo(list, item, max) {
    list.push(item);
    if (list.length > max) list.splice(0, list.length - max);
  }

  function saveNow() {
    saveTimer?.();
    saveTimer = null;
    if (isDemo) return;
    try {
      writeLocal(STORAGE_KEY, {
        ring: ring.slice(-STORE_RING_MAX),
        outbox: outbox.slice(-OUTBOX_MAX),
        pendingTrouble,
      });
    } catch { /* ignore */ }
  }

  function scheduleSave() {
    if (isDemo || saveTimer) return;
    saveTimer = makeTimeout(() => { saveTimer = null; saveNow(); }, SAVE_DEBOUNCE_MS);
  }

  function markAlive() {
    if (!started || isDemo) return;
    writeLocal(ALIVE_KEY, { at: Date.now(), screen: currentScreen });
  }

  function markGoodbye() {
    removeLocal(ALIVE_KEY);
  }

  function appInfo() {
    const ua = String(globalThis.navigator?.userAgent ?? '');
    const player = getPlayer();
    const w = globalThis.screen?.width || globalThis.innerWidth || 0;
    const h = globalThis.screen?.height || globalThis.innerHeight || 0;
    return {
      build: fresh.build?.() ?? null,
      view: app?.view ?? 'desktop',
      player: isDemo ? 'demo' : (player?.platform ?? 'web'),
      system: parseSystem(ua),
      model: parseModel(ua, player),
      browser: parseBrowser(ua),
      screen: `${w}x${h}`,
      motion: level(),
    };
  }

  function stripInternal(entry) {
    const out = {};
    for (const [k, v] of Object.entries(entry)) {
      if (k === '_seq' || v === undefined) continue;
      out[k] = v;
    }
    return out;
  }

  function buildPayload(entries, trouble = null) {
    const info = appInfo();
    const clean = entries.slice(-BATCH_MAX).map(stripInternal);
    const cleanTrouble = trouble ? {
      screen: String(trouble.screen || currentScreen || 'unknown').slice(0, 64),
      words: sanitizeText(trouble.words ?? '', 240) ?? '',
    } : undefined;
    while (clean.length > 0) {
      const candidate = cleanTrouble ? { app: info, entries: clean, trouble: cleanTrouble } : { app: info, entries: clean };
      if (utf8Bytes(JSON.stringify(candidate)) <= BATCH_BYTES_MAX) return candidate;
      clean.shift();
    }
    return cleanTrouble ? { app: info, entries: [], trouble: cleanTrouble } : { app: info, entries: [] };
  }

  function scheduleErrorFlush() {
    if (errorFlushTimer || isDemo) return;
    errorFlushTimer = makeTimeout(() => {
      errorFlushTimer = null;
      flush();
    }, ERROR_FLUSH_MS);
  }

  function record(entry, { urgent = false } = {}) {
    try {
      const full = { at: Date.now(), ...entry, _seq: ++seq };
      pushTo(ring, full, MEM_MAX);
      pushTo(outbox, full, OUTBOX_MAX);
      scheduleSave();
      if (urgent) scheduleErrorFlush();
      return full;
    } catch {
      return null;
    }
  }

  async function flush({ keepalive = false, trouble = null, includeHistory = false } = {}) {
    try {
      if (isDemo) return { ok: true, demo: true };
      if (!source.isConnected?.()) {
        if (trouble) {
          pendingTrouble = trouble;
          saveNow();
        }
        return { ok: false, offline: true };
      }
      if (flushing && !trouble && !keepalive) {
        flushPending = true;
        return { ok: false, busy: true };
      }

      const activeTrouble = trouble || pendingTrouble;
      let batchSource;
      if (includeHistory) {
        // Trouble press: send everything from before (ring + unsent outbox, deduplicated by _seq).
        const bySeq = new Map();
        for (const e of ring) bySeq.set(e._seq ?? `${e.at}:${e.kind}:${Math.random()}`, e);
        for (const e of outbox) bySeq.set(e._seq ?? `${e.at}:${e.kind}:${Math.random()}`, e);
        batchSource = [...bySeq.values()].sort((a, b) => (a.at - b.at) || ((a._seq ?? 0) - (b._seq ?? 0)));
      } else {
        batchSource = outbox;
      }

      if (!batchSource.length && !activeTrouble) return { ok: true, empty: true };
      const sentSeqs = new Set(batchSource.slice(-BATCH_MAX).map((e) => e._seq).filter((s) => s !== undefined));
      const payload = buildPayload(batchSource, activeTrouble);
      if (typeof source.sendDiary !== 'function') {
        if (trouble) { pendingTrouble = trouble; saveNow(); }
        return { ok: false };
      }

      flushing = true;
      const epoch = clearEpoch;
      const res = await source.sendDiary(payload, { keepalive });
      if (epoch !== clearEpoch || res?.unauthorized) return { ok: false };
      if (res?.ok) {
        outbox = outbox.filter((e) => e._seq !== undefined && !sentSeqs.has(e._seq));
        // It arrived, but what somebody told us was not written down: say so, and tell it again later.
        const isLost = Boolean(activeTrouble) && !res.trouble;
        if (activeTrouble) pendingTrouble = isLost ? activeTrouble : null;
        saveNow();
        return { ok: !isLost };
      }
      if (trouble) pendingTrouble = trouble;
      saveNow();
      return { ok: false };
    } catch {
      if (trouble) {
        try { pendingTrouble = trouble; saveNow(); } catch { /* ignore */ }
      }
      return { ok: false };
    } finally {
      flushing = false;
      if (flushPending && (outbox.length || pendingTrouble)) {
        flushPending = false;
        scheduleErrorFlush();
      }
    }
  }

  function flushBurst() {
    burstTimer?.();
    burstTimer = null;
    if (!burstKey) return;
    const key = burstKey;
    const at = burstAt || Date.now();
    burstKey = null;
    burstAt = 0;
    record({ at, kind: 'step', what: 'keys', screen: currentScreen, id: key });
  }

  function addListener(target, type, fn, opts) {
    if (!target?.addEventListener) return;
    target.addEventListener(type, fn, opts);
    listeners.push([target, type, fn, opts]);
  }

  function clearListeners() {
    for (const [target, type, fn, opts] of listeners) {
      try { target.removeEventListener?.(type, fn, opts); } catch { /* ignore */ }
    }
    listeners = [];
    unsubStatus?.();
    unsubStatus = null;
  }

  return {
    start(appRef, { screen = null, isDemo: demo = false } = {}) {
      try {
        this.reset();
        app = appRef;
        screenEl = screen;
        isDemo = Boolean(demo);
        started = true;
        currentScreen = app?.isConnecting ? 'connect' : 'opening';

        // Hydrate stored ring (last 60) and offline outbox (up to 200).
        if (!isDemo) {
          const prev = readLocal(STORAGE_KEY);
          if (prev && typeof prev === 'object') {
            if (Array.isArray(prev.ring)) ring = prev.ring.slice(-STORE_RING_MAX).map((e) => ({ ...e, _seq: ++seq }));
            if (Array.isArray(prev.outbox)) outbox = prev.outbox.slice(-OUTBOX_MAX).map((e) => ({ ...e, _seq: ++seq }));
            if (prev.pendingTrouble && typeof prev.pendingTrouble === 'object') pendingTrouble = prev.pendingTrouble;
          }
          // (f) Detect unclean shutdown from the previous run.
          const prevAlive = readLocal(ALIVE_KEY);
          if (prevAlive && typeof prevAlive === 'object') {
            record({
              at: Number.isFinite(prevAlive.at) ? prevAlive.at : Date.now(),
              kind: 'crash',
              message: 'unclean_exit',
              stack: null,
              screen: typeof prevAlive.screen === 'string' ? prevAlive.screen : null,
            }, { urgent: true });
          }
          markAlive();
        }

        // (a) Uncaught errors and rejected promises.
        addListener(globalThis, 'error', (event) => {
          try {
            const err = event?.error;
            const msg = sanitizeText(err?.message || event?.message || 'error', 300);
            const stack = sanitizeText(err?.stack || (event?.filename ? `${event.filename}:${event.lineno ?? 0}:${event.colno ?? 0}` : null), 1000, { isStack: true });
            record({ kind: 'error', message: msg, stack, screen: currentScreen }, { urgent: true });
          } catch { /* silent */ }
        });

        addListener(globalThis, 'unhandledrejection', (event) => {
          try {
            const reason = event?.reason;
            const msg = sanitizeText(reason?.message ?? (typeof reason === 'string' ? reason : String(reason ?? 'unhandled_rejection')), 300);
            const stack = sanitizeText(reason?.stack ?? null, 1000, { isStack: true });
            record({ kind: 'error', message: msg, stack, screen: currentScreen }, { urgent: true });
          } catch { /* silent */ }
        });

        // (c) Button clicks resolved to language keys (deferred so zero work runs during a key press).
        if (screenEl && !isDemo) {
          addListener(screenEl, 'click', (event) => {
            const target = event?.target;
            makeTimeout(() => {
              try {
                const btn = target?.closest?.('button');
                if (!btn || btn.classList?.contains('key')) return;
                const explicit = btn.dataset?.diaryKey;
                const labelKey = explicit || keyFor(btn.textContent) || keyFor(btn.getAttribute?.('aria-label'));
                if (!labelKey) return;
                record({ kind: 'step', what: 'button', screen: currentScreen, id: labelKey });
              } catch { /* silent */ }
            }, 0);
          });
        }

        // Goodbye & flush on page hide / leave.
        const onLeave = () => {
          try {
            flushBurst();
            markGoodbye();
            saveNow();
            const now = Date.now();
            if (now - lastLeaveFlushAt < 500) return;
            lastLeaveFlushAt = now;
            flush({ keepalive: true });
          } catch { /* silent */ }
        };
        addListener(globalThis, 'pagehide', onLeave);
        addListener(globalThis, 'beforeunload', onLeave);
        if (typeof document !== 'undefined') {
          addListener(document, 'visibilitychange', () => {
            try {
              if (document.visibilityState === 'hidden') onLeave();
              else if (document.visibilityState === 'visible') markAlive();
            } catch { /* silent */ }
          });
        }

        if (!isDemo) {
          periodicTimer = makeInterval(() => { flush(); }, PERIODIC_FLUSH_MS);
          if (typeof source.onStatus === 'function') {
            unsubStatus = source.onStatus((away) => {
              if (!away && (outbox.length || pendingTrouble)) flush();
            });
          }
          if (outbox.length || pendingTrouble) scheduleErrorFlush();
        }
      } catch { /* never break app startup */ }
    },

    setScreen(name) {
      try {
        if (!name) return;
        currentScreen = String(name).slice(0, 64);
        markAlive();
      } catch { /* silent */ }
    },

    getScreen: () => currentScreen,

    // (c) Steps: screen opened, playing, stopping, search word count (NEVER search text).
    step(what, screen = currentScreen, id = null) {
      try {
        if (screen) currentScreen = String(screen).slice(0, 64);
        const safeId = id != null ? sanitizeText(String(id), 80) : null;
        return record({ kind: 'step', what: String(what), screen: currentScreen, id: safeId });
      } catch {
        return null;
      }
    },

    // (c) Search step: ONLY the count of words typed, NEVER the words themselves!
    searchCount(query) {
      try {
        const trimmed = String(query ?? '').trim();
        const words = trimmed ? trimmed.split(/\s+/).length : 0;
        return record({ kind: 'step', what: 'search', screen: 'search', id: String(words) });
      } catch {
        return null;
      }
    },

    // (c) Key press burst coalescing: at most one entry per burst, zero work during keydown!
    noteKey(name) {
      try {
        if (!name || isDemo) return;
        burstKey = String(name);
        if (!burstAt) burstAt = Date.now();
        burstTimer?.();
        burstTimer = makeTimeout(flushBurst, BURST_MS);
      } catch { /* silent */ }
    },

    // (a) Explicit error helper (also triggered by global listeners).
    error(message, stack = null, screen = currentScreen) {
      try {
        return record({
          kind: 'error',
          message: sanitizeText(message, 300),
          stack: sanitizeText(stack, 1000, { isStack: true }),
          screen: screen || currentScreen,
        }, { urgent: true });
      } catch {
        return null;
      }
    },

    // (b) API calls that failed or took over 1 second (route pattern only, never stream URLs or queries).
    call({ route, status = 0, ms = 0, error = null } = {}) {
      try {
        const pattern = normalizeRoute(route);
        if (pattern === '/api/diary') return null;
        return record({
          kind: 'call',
          route: pattern,
          status: Number.isFinite(status) ? status : 0,
          ms: Math.max(0, Math.round(Number(ms) || 0)),
          error: error ? sanitizeText(error, 80) : null,
        });
      } catch {
        return null;
      }
    },

    // (d) Player telemetry: first_picture, stall, resumed, file_failed, ended.
    play({ play = null, event, ms = null, code = null, file = null } = {}) {
      try {
        if (!event) return null;
        return record({
          kind: 'play',
          play: play ? String(play).slice(0, 64) : null,
          event: String(event),
          ms: ms != null && Number.isFinite(ms) ? Math.max(0, Math.round(ms)) : null,
          code: code != null ? sanitizeText(String(code), 200) : null,
          file: sanitizeFileId(file),
        });
      } catch {
        return null;
      }
    },

    updatePlayMs(entry, ms) {
      try {
        if (!entry || typeof entry !== 'object') return;
        if (ms != null && Number.isFinite(ms)) {
          entry.ms = Math.max(0, Math.round(ms));
          scheduleSave();
        }
      } catch { /* silent */ }
    },

    // (e) Slow moments: start, screen (> 1s), key (> 300ms).
    slow(what, ms) {
      try {
        return record({
          kind: 'slow',
          what: String(what),
          ms: Math.max(0, Math.round(Number(ms) || 0)),
        });
      } catch {
        return null;
      }
    },

    // Triggered by the ONE BUTTON "Something is wrong": sends everything immediately, or keeps for later.
    async reportTrouble({ screen = currentScreen, words = '' } = {}) {
      try {
        flushBurst();
        const trouble = {
          screen: String(screen || currentScreen || 'unknown').slice(0, 64),
          words: sanitizeText(words ?? '', 240) ?? '',
        };
        const res = await flush({ trouble, includeHistory: true });
        return { sent: Boolean(res?.ok) };
      } catch {
        return { sent: false };
      }
    },

    flush,

    entries: () => ring.map(stripInternal),
    outbox: () => outbox.map(stripInternal),

    clearStorage() {
      try {
        clearEpoch += 1;
        saveTimer?.();
        errorFlushTimer?.();
        burstTimer?.();
        saveTimer = errorFlushTimer = burstTimer = null;
        burstKey = null;
        burstAt = 0;
        flushPending = false;
        ring = [];
        outbox = [];
        pendingTrouble = null;
        removeLocal(STORAGE_KEY);
        removeLocal(ALIVE_KEY);
      } catch { /* ignore */ }
    },

    reset() {
      errorFlushTimer?.();
      periodicTimer?.();
      saveTimer?.();
      burstTimer?.();
      errorFlushTimer = periodicTimer = saveTimer = burstTimer = null;
      burstKey = null;
      burstAt = 0;
      clearListeners();
      ring = [];
      outbox = [];
      pendingTrouble = null;
      app = null;
      screenEl = null;
      started = false;
      isDemo = false;
      flushing = false;
      flushPending = false;
      lastLeaveFlushAt = 0;
      currentScreen = 'opening';
    },
  };
}

export const diary = createDiary();

// The ONE "Something is wrong" button used on Settings, in the Player, and on every error screen.
// One press sends everything; says "Sent, thank you" or "Will be sent later". No form, no question.
export function troubleButton({ screen = null, words = '', className = 'btn-text', tabindex = null, iconName = null } = {}) {
  let pressed = false;
  const btn = button(tr('diary.wrong'), iconName, {
    class: `${className} btn-trouble`.trim(),
    tabindex,
    'data-diary-key': 'diary.wrong',
    onclick: async () => {
      if (pressed) return;
      pressed = true;
      const res = await diary.reportTrouble({ screen: screen || diary.getScreen(), words });
      const label = tr(res.sent ? 'diary.sent' : 'diary.later');
      btn.classList.add('is-sent');
      btn.setAttribute('aria-label', label);
      btn.replaceChildren(...[iconName && icon(iconName), el('span', {}, label)].filter(Boolean));
    },
  });
  return btn;
}
