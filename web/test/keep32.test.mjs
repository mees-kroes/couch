// Keep on phone (keep32): offline downloads, ring states, keep(json) payload, address refresh,
// stop/remove menus, instant local playback + parallel kept:true companion + KEPT_GONE fallback,
// offline places sync, offline My list & title view, online return guards, gating, and files.json.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, beforeEach, test } from 'node:test';
import { computeBuild, writeVersion } from '../scripts/stamp.mjs';
import { resetBridge } from '../site/js/bridge.js';
import { diary } from '../site/js/diary.js';
import { earlySearcher } from '../site/js/early.js';
import { keep } from '../site/js/keep.js';
import { registerLanguage, resetLanguages } from '../site/js/language.js';
import { setLevel } from '../site/js/motion.js';
import { source } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
const realNow = Date.now.bind(Date);
const realFetch = globalThis.fetch.bind(globalThis);
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const COUCH_PLAYER_SRC = readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8');
const NL_LANG = JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8'));
const RING_C = 2 * Math.PI * 9;

const waitMs = (ms = 20) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(fn, what = 'condition', timeoutMs = 4000) {
  const start = realNow();
  while (realNow() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

// Somebody walks through the pages until `seen`. One page alone may have nothing to ask Couch: what was just asked is still known.
async function walkUntil(page, seen, what) {
  let step = 0;
  await waitUntil(() => {
    if (seen()) return true;
    const tabs = all(page, '.tab');
    tabs[(step += 1) % tabs.length]?.click();
    return false;
  }, what);
}

const flush = async (n = 8) => {
  for (let i = 0; i < n; i += 1) await new Promise((r) => setImmediate(r));
};

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

// Intercepts only local /kept/... paths (served by the Android WebView in real life) and records headers.
const localKeptFiles = new Map();
const localKeptFetches = [];
let testFetchHook = null;
globalThis.fetch = async (input, init) => {
  const urlStr = typeof input === 'string' ? input : (input?.url ?? String(input));
  let pathname = urlStr;
  try { pathname = new URL(urlStr, 'http://127.0.0.1').pathname; } catch { /* relative */ }
  if (testFetchHook) {
    const hooked = await testFetchHook(urlStr, pathname, init, () => realFetch(input, init));
    if (hooked !== undefined) return hooked;
  }
  if (pathname.startsWith('/kept/')) {
    const headers = init?.headers ?? {};
    localKeptFetches.push({ url: urlStr, pathname, headers });
    if (localKeptFiles.has(pathname)) {
      const body = localKeptFiles.get(pathname);
      return new Response(body, { status: 200, headers: { 'Content-Type': 'text/vtt; charset=utf-8' } });
    }
    return new Response('not found', { status: 404 });
  }
  return realFetch(input, init);
};

// Pretend Android app built through the real site/js/couch-player.js Android adapter.
function createPretendApp({ canKeep = true, online = true, keptList = [] } = {}) {
  const entries = new Map();
  for (const item of keptList) {
    if (item?.key) entries.set(item.key, structuredClone(item));
  }
  let isOnline = online;
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  const calls = [];
  const win = {
    document: {},
    navigator: { userAgent: 'Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/120.0.0.0 Mobile Safari/537.36' },
  };

  const android = {
    abilities: () => JSON.stringify({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    canPlayLive: () => true,
    canSwap: () => true,
    load(json) {
      const source = JSON.parse(json);
      calls.push({ method: 'load', source });
      Object.assign(state, { state: 'loading', currentTime: source.startTime || 0, duration: 0 });
    },
    warm(json) { calls.push({ method: 'warm', source: json ? JSON.parse(json) : null }); },
    swap(json) { calls.push({ method: 'swap', source: JSON.parse(json) }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    play() { calls.push({ method: 'play' }); },
    pause() { calls.push({ method: 'pause' }); state.state = 'paused'; },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
    setAudioTrack(id) { calls.push({ method: 'setAudioTrack', id }); },
    setSubtitleTrack(id) { calls.push({ method: 'setSubtitleTrack', id }); },
    setExternalSubtitle(url) { calls.push({ method: 'setExternalSubtitle', url }); },
    setVolume(v) { calls.push({ method: 'setVolume', v }); },
    setMuted(m) { calls.push({ method: 'setMuted', m }); },
    getState: () => JSON.stringify(state),
    exit() { calls.push({ method: 'exit' }); },
  };

  if (canKeep) {
    android.canKeep = () => true;
    android.keep = (json) => {
      const payload = JSON.parse(json);
      calls.push({ method: 'keep', payload });
      const prev = entries.get(payload.key);
      entries.set(payload.key, {
        key: payload.key,
        file: payload.file,
        state: 'waiting',
        bytes: payload.bytes || 0,
        got: prev?.got || 0,
        added_ms: prev?.added_ms || realNow(),
        info: payload.info,
        picture: prev?.picture || payload.picture,
        words: prev?.words || [],
      });
    };
    android.keepStop = (key) => {
      calls.push({ method: 'keepStop', key });
      entries.delete(key);
    };
    android.keepRemove = (key) => {
      calls.push({ method: 'keepRemove', key });
      entries.delete(key);
    };
    android.keepNow = (key) => {
      calls.push({ method: 'keepNow', key });
    };
    android.kept = () => JSON.stringify([...entries.values()]);
    android.online = () => isOnline;
  }

  win.CouchAndroid = android;
  new Function('window', COUCH_PLAYER_SRC)(win);
  const player = win.CouchBridge.connect();

  return {
    player,
    android,
    entries,
    calls,
    loads: () => calls.filter((c) => c.method === 'load').map((c) => c.source),
    seeks: () => calls.filter((c) => c.method === 'seek').map((c) => c.seconds),
    keepCalls: () => calls.filter((c) => c.method === 'keep').map((c) => c.payload),
    stopCalls: () => calls.filter((c) => c.method === 'keepStop').map((c) => c.key),
    removeCalls: () => calls.filter((c) => c.method === 'keepRemove').map((c) => c.key),
    nowCalls: () => calls.filter((c) => c.method === 'keepNow').map((c) => c.key),
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      win.__couchPlayerDispatch(event, payload);
    },
    emitKept(entry) {
      if (!entry.state || entry.state === 'removed' || entry.state === 'stopped') {
        entries.delete(entry.key);
      } else {
        entries.set(entry.key, structuredClone(entry));
      }
      win.__couchPlayerDispatch('kept', entry);
    },
    setOnline(flag) {
      isOnline = Boolean(flag);
      win.__couchPlayerDispatch('online', { online: isOnline });
    },
  };
}

function makeKeptMovie({
  id = 'movie-2001',
  name = 'The Lantern Maker',
  year = '2021',
  profile = 'maple-nora',
  state = 'done',
  file = `${id}-fhd-1`,
  bytes = 1_200_000_000,
  got = state === 'done' ? bytes : 0,
  words = [],
  parts = [],
  added_ms = realNow() - 60_000,
} = {}) {
  return {
    key: id,
    file,
    state,
    bytes,
    got,
    added_ms,
    picture: `/kept/${id}.jpg`,
    words,
    info: {
      profile,
      id,
      kind: 'movie',
      name,
      year,
      lastYear: null,
      genres: ['adventure', 'fantasy'],
      length: [{ key: 'duration', minutes: 142 }],
      runtime: 142,
      score: 4.3,
      synopsis: 'An apprentice travels along a coastal railway to return a lost brass lantern.',
      cast: ['Bram Vermeer', 'Sanne Dijk'],
      line: year,
      artKind: 'titled',
      artTall: false,
      logoRatio: 4.2,
      pictureName: `${id}.jpg`,
      wideName: `${id}-hero.jpg`,
      pictureUrl: `/kept/${id}.jpg`,
      wideUrl: `/kept/${id}.jpg`,
      expectedSeconds: 142 * 60,
      watchedBefore: false,
      parts,
    },
  };
}

function makeKeptEpisode({
  id = 'series-2002',
  name = 'Harbour of Glass',
  s = 1,
  e = 1,
  episodeName = 'First Fog',
  episodeSynopsis = 'A freighter arrives without its manifest.',
  profile = 'maple-nora',
  state = 'done',
  file = `${id}-s${s}e${e}-fhd-1`,
  bytes = 600_000_000,
  got = state === 'done' ? bytes : 0,
  words = [],
  parts = [{ kind: 'intro', start_ms: 20000, end_ms: 80000 }],
  added_ms = realNow() - 60_000,
} = {}) {
  return {
    key: `${id}:${s}:${e}`,
    file,
    state,
    bytes,
    got,
    added_ms,
    picture: `/kept/${id}-s${s}e${e}.jpg`,
    words,
    info: {
      profile,
      id,
      kind: 'series',
      name,
      year: '2022',
      lastYear: null,
      genres: ['drama', 'crime'],
      length: [{ key: 'duration', minutes: 48 }],
      runtime: 48,
      score: 4.4,
      synopsis: 'Inspectors in a quiet port untangle a smuggling ring hidden inside a shipyard.',
      cast: ['Lotte Bakker', 'Daan Visser'],
      line: `S${s} E${e} · ${episodeName}`,
      artKind: 'logo',
      artTall: false,
      logoRatio: 5.1,
      pictureName: `${id}-s${s}e${e}.jpg`,
      wideName: `${id}-hero.jpg`,
      pictureUrl: `/kept/${id}-s${s}e${e}.jpg`,
      wideUrl: `/kept/${id}-hero.jpg`,
      expectedSeconds: 48 * 60,
      watchedBefore: false,
      parts,
      season: s,
      episode: e,
      episodeName,
      episodeSynopsis,
      episodeRuntime: 48,
    },
  };
}

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => {
  globalThis.fetch = realFetch;
  await svc.close();
});

beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place', 'next', 'keep'];
  localKeptFiles.clear();
  localKeptFetches.length = 0;
  testFetchHook = null;
  resetBridge();
  earlySearcher.reset();
  resetLanguages();
  keep.reset();
  diary.reset();
  setLevel('light');
  delete globalThis.CouchAndroid;
  delete globalThis.CouchTizenHost;
  delete globalThis.screen;
});

function deviceToken(household = 'maple') {
  return JSON.stringify({ token: svc.issueToken(household), household, images: IMAGES_PREFIX });
}

async function boot(path, {
  view = 'phone',
  profile = 'maple-nora',
  lang = null,
  stored = null,
  app = createPretendApp(),
  omitProfileParam = false,
} = {}) {
  const qs = [`view=${view}`];
  if (!omitProfileParam && profile) qs.push(`profile=${profile}`);
  if (lang) qs.push(`lang=${lang}`);
  const hash = path ? `#${path}` : '';
  const page = install({ url: `${svc.origin}/?${qs.join('&')}${hash}`, couchPlayer: app.player });
  globalThis.CouchAndroid = app.android;
  page.stored.set('couch-device', deviceToken('maple'));
  if (stored) {
    for (const [k, v] of Object.entries(stored)) page.stored.set(k, v);
  }
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  if (lang === 'nl') registerLanguage('nl', NL_LANG);
  await import(`../site/js/main.js?k32=${run++}`);
  return { page, app };
}

const one = (page, sel) => page.screen.querySelector(sel);
const all = (page, sel) => page.screen.querySelectorAll(sel);

// 1. Gating: canKeep() + service 'keep' + phone-only -------------------------

test('1. Gating: app without canKeep(), service without keep, and desktop/TV views stay completely unchanged', async () => {
  // 1a. App without canKeep() (older Android app), even when service advertises 'keep'.
  const oldApp = createPretendApp({ canKeep: false });
  const rOldMovie = await boot('/title/movie-2001', { view: 'phone', app: oldApp });
  await waitUntil(() => Boolean(one(rOldMovie.page, '.title-buttons')), 'movie title buttons');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health fetched');
  await flush();
  assert.ok(!one(rOldMovie.page, '.btn-keep'), 'no keep button without canKeep()');
  assert.ok(one(rOldMovie.page, '.title-buttons').querySelectorAll('button').some((b) => b.getAttribute('aria-label') === 'Download'), 'ordinary downloadButton stays when canKeep() is absent');

  const rOldSeries = await boot('/title/series-2002', { view: 'phone', app: oldApp });
  await waitUntil(() => all(rOldSeries.page, '.episode').length === 3, 'episodes rendered');
  await flush();
  assert.ok(!one(rOldSeries.page, '.keep-btn'), 'no episode keep arrows without canKeep()');
  assert.ok(!one(rOldSeries.page, '.episode-item'), 'no episode-item wrappers without canKeep()');

  // 1b. App WITH canKeep(), but service does NOT list 'keep' in /api/health can.
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'place', 'next'];
  const rNoCap = await boot('/title/series-2002', { view: 'phone', app: createPretendApp({ canKeep: true, keptList: [makeKeptEpisode({ s: 1, e: 1 })] }) });
  await waitUntil(() => all(rNoCap.page, '.episode').length === 3, 'episodes rendered without keep capability');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health fetched');
  await flush();
  assert.ok(!one(rNoCap.page, '.keep-btn'), 'no episode arrows when service lacks keep capability');

  const rNoCapSaved = await boot('/saved', { view: 'phone', app: createPretendApp({ canKeep: true, keptList: [makeKeptMovie()] }) });
  await waitUntil(() => Boolean(one(rNoCapSaved.page, '.phone-me')), 'saved rendered');
  await flush();
  assert.ok(!one(rNoCapSaved.page, '.keep-row'), 'no On your phone row without service keep capability');

  // 1c. Desktop and TV views stay unchanged even with canKeep() + service 'keep'.
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'place', 'next', 'keep'];
  const rDesktop = await boot('/title/series-2002', { view: 'desktop', app: createPretendApp({ canKeep: true }) });
  await waitUntil(() => all(rDesktop.page, '.episode').length === 3, 'desktop episodes');
  await flush();
  assert.ok(!one(rDesktop.page, '.keep-btn'), 'desktop view has no keep arrows');

  const rTv = await boot('/title/movie-2001', { view: 'tv', app: createPretendApp({ canKeep: true }) });
  await waitUntil(() => Boolean(one(rTv.page, '.is-title')), 'tv title rendered');
  await flush();
  assert.ok(!one(rTv.page, '.btn-keep'), 'TV view has no keep button');
});

// 2. Every state of the arrow, layout, unreleased episode, wifi/full notes ---

test('2. Arrow states: sibling episode button, unreleased omitted, film button replaces Download, immediate empty ring, filling ring without spinning, wifi/full notes only, done phone sign', async () => {
  svc.state.extraEpisodes = {
    'series-2002': {
      1: [{ season: 1, episode: 4, name: 'Future Tide', synopsis: 'Not out yet.', minutes: 48, still: null, is_watched: false, at: 0, out_on: '2099-05-01' }],
    },
  };
  const gate = deferred();
  svc.state.keepPlan = async () => {
    await gate.promise;
    return null;
  };

  const { page, app } = await boot('/title/series-2002', { view: 'phone', lang: 'nl' });
  await waitUntil(() => all(page, '.keep-btn').length === 3, '3 keep buttons for 3 released episodes');

  // Unreleased episode (S1E4) exists in list, has NO keep button.
  const epButtons = all(page, '.episode');
  assert.equal(epButtons.length, 4, 'all 4 episodes rendered');
  const keepBtns = all(page, '.keep-btn');
  assert.equal(keepBtns.length, 3, 'unreleased episode has no keep arrow');
  for (const epBtn of epButtons) {
    assert.ok(!epBtn.querySelector('.keep-btn'), 'keep button is never nested inside episode button');
  }
  for (const kb of keepBtns) {
    assert.ok(!kb.closest('.episode'), 'keep button is a sibling, not descendant of .episode');
    assert.equal(kb.dataset.keep, 'idle');
  }
  // Series title buttons have NO file download button when keep is enabled.
  const seriesTopBtns = one(page, '.title-buttons').querySelectorAll('button');
  assert.ok(!seriesTopBtns.some((b) => b.classList.contains('btn-keep') || b.getAttribute('aria-label') === 'Downloaden'), 'series has no top-level download button');

  // CSS invariants: >= 48px touch target, fixed height per row, no spinning animation on ring.
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');
  assert.match(phoneCss, /\.keep-btn\s*\{[^}]*width:\s*48px/, '.keep-btn is at least 48px wide');
  assert.match(phoneCss, /\.keep-btn\s*\{[^}]*height:\s*74px/, '.keep-btn has uniform height in every row');
  assert.ok(!/\.keep-ring[^{]*\{[^}]*animation/i.test(phoneCss), 'ring never spins via CSS animation');

  // Press arrow on S1E2: empty ring appears AT ONCE before service answers!
  const ep2Btn = keepBtns.find((b) => b.dataset.key === 'series-2002:1:2');
  const ep2Note = ep2Btn.parentNode.querySelector('.keep-note');
  assert.ok(ep2Btn && ep2Note);
  ep2Btn.click();
  assert.equal(ep2Btn.dataset.keep, 'waiting', 'empty ring shown immediately before network response');
  const fillCircle = ep2Btn.querySelector('.keep-ring-fill');
  assert.ok(fillCircle, 'ring SVG is mounted');
  assert.equal(fillCircle.getAttribute('stroke-dashoffset'), RING_C.toFixed(2), 'empty ring starts at full offset (0%)');
  assert.equal(ep2Note.hidden, true, 'no text shown for waiting state');
  assert.equal(app.keepCalls().length, 0, 'keep() not called yet before service answers');

  // Let service answer -> keep() called.
  gate.resolve();
  await waitUntil(() => app.keepCalls().length === 1, 'keep() invoked');
  const sent = app.keepCalls()[0];

  // Progress 25% -> stroke-dashoffset moves directly with got/bytes, no note.
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'coming', bytes: 1_000_000_000, got: 250_000_000, info: sent.info });
  assert.equal(ep2Btn.dataset.keep, 'coming');
  assert.equal(ep2Btn.querySelector('.keep-ring-fill').getAttribute('stroke-dashoffset'), (RING_C * 0.75).toFixed(2));
  assert.equal(ep2Note.hidden, true, 'coming gets no text');

  // Progress 75% -> ring fills to 75%.
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'coming', bytes: 1_000_000_000, got: 750_000_000, info: sent.info });
  assert.equal(ep2Btn.querySelector('.keep-ring-fill').getAttribute('stroke-dashoffset'), (RING_C * 0.25).toFixed(2));

  // State 'wifi' -> short Dutch line "Wacht op wifi".
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'wifi', bytes: 1_000_000_000, got: 750_000_000, info: sent.info });
  assert.equal(ep2Btn.dataset.keep, 'wifi');
  assert.equal(ep2Note.hidden, false);
  assert.equal(ep2Note.textContent, 'Wacht op wifi');

  // State 'full' -> short Dutch line "Geen ruimte op je telefoon".
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'full', bytes: 1_000_000_000, got: 750_000_000, info: sent.info });
  assert.equal(ep2Btn.dataset.keep, 'full');
  assert.equal(ep2Note.hidden, false);
  assert.equal(ep2Note.textContent, 'Geen ruimte op je telefoon');

  // State 'address' -> no text!
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'address', bytes: 1_000_000_000, got: 750_000_000, info: sent.info });
  assert.equal(ep2Note.hidden, true, 'address state gets no text');

  // State 'done' -> filled phone sign (icon-cut), no text.
  app.emitKept({ key: 'series-2002:1:2', file: sent.file, state: 'done', bytes: 1_000_000_000, got: 1_000_000_000, info: sent.info });
  assert.equal(ep2Btn.dataset.keep, 'done');
  assert.ok(ep2Btn.querySelector('svg.icon-cut'), 'done shows filled phone cutout icon');
  assert.ok(!ep2Btn.querySelector('.keep-ring'), 'ring removed when done');
  assert.equal(ep2Note.hidden, true, 'done gets no text');

  // Film title page: .btn-keep replaces ordinary Download button in .title-buttons.
  const movieBoot = await boot('/title/movie-2001', { view: 'phone', lang: 'nl' });
  await waitUntil(() => Boolean(one(movieBoot.page, '.btn-keep')), 'movie keep button rendered');
  const movieBtns = one(movieBoot.page, '.title-buttons').querySelectorAll('button');
  assert.equal(movieBtns.filter((b) => b.classList.contains('btn-keep')).length, 1, 'single keep button in movie row');
  assert.equal(movieBtns.filter((b) => b.getAttribute('aria-label') === 'Downloaden').length, 1, 'ordinary file download replaced by keep button');
});

// 3. Requirement 4 order & full keep(json) payload ---------------------------

test('3. Order of keep flow and complete keep(json) payload (url, bytes, file, external words <=3 with Bearer headers, pictures, info)', async () => {
  svc.state.chosenBytes = 1_850_000_000;
  svc.state.fileMeta = () => ({
    chosen_bytes: 1_850_000_000,
    subtitles: [
      {
        language: 'en',
        tracks: [
          { id: 'sub-en-emb', origin: 'embedded', index: 3, track: 0, is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-en-good', origin: 'matched', url: '/api/subtitles/sub-en-good', is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-en-extra', origin: 'other', url: '/api/subtitles/sub-en-extra', is_forced: false, is_sdh: false, is_synced: false },
        ],
      },
      {
        language: 'nl',
        tracks: [
          { id: 'sub-nl-emb', origin: 'embedded', index: 4, track: 1, is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-nl-matched', origin: 'matched', url: '/api/subtitles/sub-nl-matched', is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-nl-other', origin: 'other', url: '/api/subtitles/sub-nl-other', is_forced: false, is_sdh: false, is_synced: false },
        ],
      },
      {
        language: 'de',
        tracks: [
          { id: 'sub-de-other', origin: 'other', url: '/api/subtitles/sub-de-other', is_forced: false, is_sdh: false, is_synced: false },
        ],
      },
    ],
  });

  const order = [];
  const gate = deferred();
  svc.state.keepPlan = async ({ body }) => {
    order.push({ step: 'service', body });
    await gate.promise;
    return null;
  };

  const { page, app } = await boot('/title/series-2002', { view: 'phone', profile: 'maple-nora' });
  await waitUntil(() => all(page, '.keep-btn').length === 3, 'keep buttons ready');

  const btn = all(page, '.keep-btn').find((b) => b.dataset.key === 'series-2002:1:2');
  btn.click();
  order.push({ step: 'ring', state: btn.dataset.keep });

  await waitUntil(() => order.some((o) => o.step === 'service'), 'POST /api/play received');
  assert.equal(order[0].step, 'ring', 'step 1: empty ring before service answer');
  assert.equal(order[0].state, 'waiting');
  assert.equal(order[1].step, 'service', 'step 2: POST /api/play/{id} with keep');
  assert.equal(order[1].body.keep, true);
  assert.equal(order[1].body.season, 1);
  assert.equal(order[1].body.episode, 2);
  assert.ok(order[1].body.can_play, 'can_play sent');
  assert.equal(order[1].body.file, undefined, 'no file on initial keep');
  assert.equal(app.keepCalls().length, 0, 'keep() waits for service');

  gate.resolve();
  await waitUntil(() => app.keepCalls().length === 1, 'step 3: keep(json) sent to app');
  const payload = app.keepCalls()[0];

  assert.equal(payload.key, 'series-2002:1:2');
  assert.match(payload.url, /^https?:\/\//);
  assert.equal(payload.bytes, 1_850_000_000);
  assert.ok(payload.file, 'file id included');
  assert.equal(payload.title, 'Harbour of Glass');
  assert.match(payload.line, /S1 E2/);
  assert.match(payload.line, /Low Tide/);
  assert.match(payload.picture, /^http:\/\/127\.0\.0\.1:/, 'full picture URL');
  assert.match(payload.wide, /^http:\/\/127\.0\.0\.1:/, 'full wide URL');
  assert.ok(payload.length_ms > 0, 'length_ms populated');
  assert.ok(Array.isArray(payload.parts) && payload.parts.length > 0, 'parts included');

  // External subtitles matching Nora's ['en', 'nl'], at most 3, with Bearer headers, excluding embedded & German.
  assert.equal(payload.words.length, 3, 'at most 3 external subtitles');
  assert.ok(payload.words.every((w) => w.language === 'en' || w.language === 'nl'), 'only person languages included');
  assert.ok(payload.words.every((w) => w.url.includes('/api/subtitles/')), 'only external subtitle URLs');
  assert.ok(payload.words.every((w) => /^Bearer [0-9a-z]+$/i.test(w.headers?.Authorization ?? '')), 'Authorization header attached');
  assert.ok(payload.words.some((w) => w.language === 'en') && payload.words.some((w) => w.language === 'nl'), 'covers both preferred languages');

  // info carries everything needed offline.
  assert.equal(payload.info.profile, 'maple-nora');
  assert.equal(payload.info.id, 'series-2002');
  assert.equal(payload.info.kind, 'series');
  assert.equal(payload.info.season, 1);
  assert.equal(payload.info.episode, 2);
  assert.equal(payload.info.episodeName, 'Low Tide');
  assert.ok(payload.info.synopsis && payload.info.genres.length > 0);
});

// 4. Nothing ready -----------------------------------------------------------

test('4. Nothing ready: reverts to arrow, never calls keep(), shows "Hiervan is nu niets klaar om te downloaden."', async () => {
  svc.state.keepNone = true;
  const { page, app } = await boot('/title/movie-2001', { view: 'phone', lang: 'nl' });
  await waitUntil(() => Boolean(one(page, '.btn-keep')), 'movie keep button ready');

  const btn = one(page, '.btn-keep');
  btn.click();
  await waitUntil(() => Boolean(one(page, '.notice')), 'notice shown');

  assert.equal(btn.dataset.keep, 'idle', 'reverts back to arrow');
  assert.equal(app.keepCalls().length, 0, 'keep() is not called when nothing is ready');
  assert.equal(one(page, '.notice').textContent, 'Hiervan is nu niets klaar om te downloaden.');
});

// 5. State address refresh (silent, 1/min cooldown, and on app open) ---------

test('5. State address: silently refreshes same file with no notice, at most once a minute, and on app open', async (t) => {
  // 5a. While open: emit 'address' -> silent refresh, cooldown 60s, then refresh again after 61s.
  t.mock.timers.enable({ apis: ['Date'], now: realNow() });
  const initialEntry = makeKeptMovie({ id: 'movie-2001', state: 'coming', file: 'movie-2001-fhd-1', got: 400_000_000 });
  const { page, app } = await boot('/title/movie-2001', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ keptList: [initialEntry] }),
  });
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health ready');
  await flush();

  app.emitKept({ ...initialEntry, state: 'address' });
  await waitUntil(() => app.keepCalls().length === 1, 'address refresh calls keep()');

  const playReq = svc.state.playStarts.find((p) => p.body.keep === true && p.body.file === 'movie-2001-fhd-1');
  assert.ok(playReq, 'POST /api/play asked with keep:true and the same file');
  assert.equal(app.keepCalls()[0].url, 'https://cdn.example/refreshed/movie-2001-fhd-1.mp4', 'refreshed URL handed to app');
  assert.equal(app.keepCalls()[0].file, 'movie-2001-fhd-1');
  assert.ok(!one(page, '.notice'), 'no notice shown to user');

  // 10 seconds later: second 'address' event must NOT ask again (cooldown 60s).
  t.mock.timers.setTime(Date.now() + 10_000);
  app.emitKept({ ...initialEntry, state: 'address' });
  await waitMs(60);
  assert.equal(app.keepCalls().length, 1, 'rate-limited within 1 minute');

  // 61 seconds after first refresh: third 'address' event refreshes again!
  t.mock.timers.setTime(Date.now() + 55_000);
  app.emitKept({ ...initialEntry, state: 'address' });
  await waitUntil(() => app.keepCalls().length === 2, 'refreshes again after 1 minute');

  // 5b. On app open: an entry already in state 'address' refreshes automatically once health arrives.
  svc.state.playStarts.length = 0;
  const addressEntry = makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', state: 'address', file: 'movie-2004-fhd-1', got: 200_000_000 });
  const appOpen = createPretendApp({ keptList: [addressEntry] });
  await boot('/saved', { view: 'phone', app: appOpen });
  await waitUntil(() => appOpen.keepCalls().length === 1, 'startup address refresh calls keep()');
  assert.equal(appOpen.keepCalls()[0].key, 'movie-2004');
  assert.equal(appOpen.keepCalls()[0].file, 'movie-2004-fhd-1');
  assert.equal(appOpen.keepCalls()[0].url, 'https://cdn.example/refreshed/movie-2004-fhd-1.mp4');
});

test('5c. The file of a download is gone: another one takes its place by itself, and when nothing can be had it says so and asks again later', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: realNow() });
  const half = makeKeptMovie({ id: 'movie-2001', state: 'coming', file: 'movie-2001-gone', got: 400_000_000 });
  const { page, app } = await boot('/title/movie-2001', { view: 'phone', lang: 'nl', app: createPretendApp({ keptList: [half] }) });
  await waitUntil(() => Boolean(one(page, '.btn-keep')), 'the button of the film');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health ready');
  const note = () => all(page, '.keep-note').find((n) => !n.hidden)?.textContent ?? '';
  const none = { body: { status: 'failed', id: `play${'9'.repeat(28)}`, reason: 'no_streams' } };

  // Neither that file nor another one: one plain line, the ring stays.
  svc.state.keepPlan = async () => none;
  app.emitKept({ ...half, state: 'address' });
  await waitUntil(() => note() === 'Lukt nu niet. Couch probeert het zo nog eens.', 'it says that it does not work now');
  assert.deepEqual(svc.state.playStarts.filter((p) => p.body.keep).map((p) => p.body.file ?? null), ['movie-2001-gone', null], 'first the same file, then any');
  assert.equal(app.keepCalls().length, 0);
  assert.equal(one(page, '.btn-keep').dataset.keep, 'address');

  // The next time only the old file is gone: another one is handed over, and the line goes away.
  svc.state.playStarts.length = 0;
  svc.state.keepPlan = async ({ body }) => (body.file ? none : null);
  svc.state.fileMeta = () => ({ hidden_inside: [2] });
  t.mock.timers.setTime(Date.now() + 61_000);
  app.emitKept({ ...half, state: 'address' });
  await waitUntil(() => app.keepCalls().length === 1, 'another file goes to the app');
  assert.notEqual(app.keepCalls()[0].file, 'movie-2001-gone');
  assert.ok(app.keepCalls()[0].url.startsWith('https://'));
  assert.deepEqual(app.keepCalls()[0].info.hiddenInside, [2], 'what it cannot show belongs to the file');
  app.emitKept({ ...half, file: app.keepCalls()[0].file, state: 'coming', got: 1_000_000 });
  assert.equal(note(), '', 'nothing left to say');
});

test('5d. A download that went wrong says so under its arrow, and one press begins from the start', async () => {
  const broken = makeKeptMovie({ id: 'movie-2001', state: 'failed', file: 'movie-2001-fhd-1', got: 400_000_000 });
  const { page, app } = await boot('/title/movie-2001', { view: 'phone', lang: 'nl', app: createPretendApp({ keptList: [broken] }) });
  await waitUntil(() => Boolean(one(page, '.btn-keep')), 'the button of the film');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health ready');
  const btn = one(page, '.btn-keep');
  const note = all(page, '.keep-note').find((n) => !n.hidden);
  assert.equal(btn.dataset.keep, 'idle', 'the arrow is back');
  assert.equal(note?.textContent, 'Niet gelukt. Probeer het nog eens.');
  btn.click();
  assert.equal(btn.dataset.keep, 'waiting');
  assert.equal(note.hidden, true, 'the line goes at once');
  await waitUntil(() => app.keepCalls().length === 1, 'it begins again');
  assert.deepEqual(app.calls.filter((c) => c.method.startsWith('keep')).map((c) => c.method), ['keepStop', 'keep'], 'the broken half goes first');
  assert.equal(btn.dataset.keep, 'waiting');
});

test('5e. Back in Couch: a file that was thrown away in the gallery is an arrow again, and "Stoppen" on the notification empties the ring', async () => {
  const done = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog', state: 'done', bytes: 600_000_000 });
  const busy = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', state: 'coming', bytes: 600_000_000, got: 200_000_000 });
  const { page, app } = await boot('/title/series-2002', { view: 'phone', lang: 'nl', app: createPretendApp({ keptList: [done, busy] }) });
  await waitUntil(() => all(page, '.keep-btn').length === 3, '3 keep buttons');
  const state = (key) => all(page, '.keep-btn').find((b) => b.dataset.key === key)?.dataset.keep;
  assert.equal(state('series-2002:1:1'), 'done');
  assert.equal(state('series-2002:1:2'), 'coming');

  app.emitKept({ key: 'series-2002:1:2', state: 'removed' });
  assert.equal(state('series-2002:1:2'), 'idle', 'stopped from the notification');

  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  app.entries.delete('series-2002:1:1');
  assert.equal(state('series-2002:1:1'), 'done');
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  assert.equal(state('series-2002:1:1'), 'idle', 'thrown away in the gallery');
});

// 6. Stop, mobile data, remove (tap & long press), re-fetch, My list row -----

test('6. Stop, mobile-data continue, remove (ring/phone tap and long-press), re-fetch after remove, and My list "Op je telefoon" row + summary', async () => {
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog', state: 'wifi', bytes: 600_000_000, got: 100_000_000 });
  const ep2 = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', state: 'coming', bytes: 600_000_000, got: 200_000_000 });
  const ep3 = makeKeptEpisode({ s: 1, e: 3, episodeName: 'Bell Buoy', state: 'done', bytes: 700_000_000 });
  const { page, app } = await boot('/title/series-2002', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ keptList: [ep1, ep2, ep3] }),
  });
  await waitUntil(() => all(page, '.keep-btn').length === 3, '3 keep buttons');

  const btnOf = (key) => all(page, '.keep-btn').find((b) => b.dataset.key === key);

  // Tap wifi ring -> menu has "Nu via mobiel internet" and "Stoppen".
  btnOf('series-2002:1:1').click();
  await waitUntil(() => Boolean(one(page, '.ask')), 'wifi menu open');
  const wifiMenuBtns = one(page, '.ask-buttons').querySelectorAll('button');
  assert.deepEqual(wifiMenuBtns.map((b) => b.textContent), ['Nu via mobiel internet', 'Stoppen']);
  wifiMenuBtns[0].click();
  assert.deepEqual(app.nowCalls(), ['series-2002:1:1'], 'keepNow called immediately without confirmation');
  assert.ok(!one(page, '.ask'), 'menu closes immediately');

  // Tap coming ring -> menu has "Stoppen", acts immediately and reverts to arrow.
  btnOf('series-2002:1:2').click();
  await waitUntil(() => Boolean(one(page, '.ask')), 'coming menu open');
  const comingBtns = one(page, '.ask-buttons').querySelectorAll('button');
  assert.deepEqual(comingBtns.map((b) => b.textContent), ['Stoppen']);
  comingBtns[0].click();
  assert.deepEqual(app.stopCalls(), ['series-2002:1:2'], 'keepStop called immediately');
  assert.equal(btnOf('series-2002:1:2').dataset.keep, 'idle', 'stopped episode returns to arrow');

  // Long press on done episode -> menu includes "Haal van je telefoon".
  const ep3RowBtn = all(page, '.episode')[2];
  ep3RowBtn.fire('contextmenu');
  await waitUntil(() => Boolean(one(page, '.ask')), 'long-press menu open');
  const ctxBtns = one(page, '.ask-buttons').querySelectorAll('button');
  assert.ok(ctxBtns.some((b) => b.textContent === 'Haal van je telefoon'), 'long-press menu includes remove line');
  page.press('Escape');
  await flush();

  // Tap filled phone sign -> "Haal van je telefoon" removes immediately, and arrow can fetch it again!
  btnOf('series-2002:1:3').click();
  await waitUntil(() => Boolean(one(page, '.ask')), 'done menu open');
  const doneBtns = one(page, '.ask-buttons').querySelectorAll('button');
  assert.deepEqual(doneBtns.map((b) => b.textContent), ['Haal van je telefoon']);
  doneBtns[0].click();
  assert.deepEqual(app.removeCalls(), ['series-2002:1:3'], 'keepRemove called immediately');
  assert.equal(btnOf('series-2002:1:3').dataset.keep, 'idle', 'removed episode returns to arrow');

  // Re-fetch removed episode with the arrow!
  btnOf('series-2002:1:3').click();
  await waitUntil(() => app.keepCalls().length === 1, 'removed episode fetched again');
  assert.equal(app.keepCalls()[0].key, 'series-2002:1:3');

  // My list "Op je telefoon" row with Dutch summary ("3 afleveringen, 1,9 GB") & profile filtering.
  const noraEps = [
    makeKeptEpisode({ s: 1, e: 1, profile: 'maple-nora', bytes: 600_000_000 }),
    makeKeptEpisode({ s: 1, e: 2, profile: 'maple-nora', bytes: 600_000_000 }),
    makeKeptEpisode({ s: 1, e: 3, profile: 'maple-nora', bytes: 700_000_000 }),
  ];
  const miloMovie = makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', profile: 'maple-milo', bytes: 1_500_000_000 });
  const savedBoot = await boot('/saved', {
    view: 'phone',
    profile: 'maple-nora',
    lang: 'nl',
    app: createPretendApp({ keptList: [...noraEps, miloMovie] }),
  });
  await waitUntil(() => Boolean(one(savedBoot.page, '.keep-row')), 'Op je telefoon row rendered');
  const keepRow = one(savedBoot.page, '.keep-row');
  assert.equal(keepRow.querySelector('h2').textContent, 'Op je telefoon');
  assert.equal(keepRow.querySelector('.keep-summary').textContent, '3 afleveringen, 1,9 GB');
  const cards = keepRow.querySelectorAll('.card');
  assert.equal(cards.length, 1, 'series grouped into 1 card and Milo movie excluded from Nora list');
  assert.equal(cards[0].dataset.id, 'series-2002');
});

// 7. Playback from phone with internet: instant, 700ms window, slow, tracks/vtt, KEPT_GONE ---

test('7a. Play from phone with internet: instant local start, another person movie plays locally, <=700ms companion place counts, /kept/ vtt without Bearer, single-line quality menu, reports', async () => {
  localKeptFiles.set('/kept/lantern.nl.vtt', 'WEBVTT\n\n00:00:01.000 --> 00:00:20.000\nLokale ondertitel\n');
  svc.state.placeAt = 0.25;
  // Kept by Milo, played by Nora -> must still play from the phone!
  const keptMiloMovie = makeKeptMovie({
    id: 'movie-2001',
    profile: 'maple-milo',
    words: [{ language: 'nl', label: 'Nederlands', url: '/kept/lantern.nl.vtt' }],
  });

  const { page, app } = await boot('/play/movie-2001', {
    view: 'phone',
    profile: 'maple-nora',
    lang: 'nl',
    app: createPretendApp({ keptList: [keptMiloMovie] }),
  });

  await waitUntil(() => app.loads().length === 1, 'local kept load called immediately');
  assert.ok(!one(page, '.loading'), 'no loading screen when playing kept film');
  assert.equal(app.loads()[0].kept, 'movie-2001', 'loads local kept key');
  assert.equal(app.loads()[0].url, undefined, 'no remote stream URL on kept load');

  // File opens and reports real duration (8520s); companion POST /api/play/movie-2001 with kept: true arrives within 700ms -> seeks to 0.25 * 8520 = 2130s!
  app.emit('time', { currentTime: 0, duration: 8520 });
  app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.playStarts.some((p) => p.body.kept === true), 'companion kept:true sent');
  const compReq = svc.state.playStarts.find((p) => p.body.kept === true);
  assert.equal(compReq.titleId, 'movie-2001');
  assert.equal(compReq.body.keep, undefined);
  await waitUntil(() => app.seeks().includes(2130), 'companion place_at applied within 700ms');

  // Emit embedded tracks -> start report sent to companion playId.
  app.emit('time', { currentTime: 2130, duration: 8520 });
  app.emit('tracks', {
    audio: [{ id: 'a0', language: 'en', label: 'English' }, { id: 'a1', language: 'nl', label: 'Nederlands' }],
    subtitles: [{ id: 's0', language: 'en', label: 'English' }],
  });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent via companion playId');

  // Quality menu has NO version list, only single line "Staat op je telefoon".
  const qualBtn = one(page, '.player-right').querySelectorAll('button')[1];
  qualBtn.click();
  await waitUntil(() => Boolean(one(page, '.panel-kept')), 'kept quality panel shown');
  assert.equal(one(page, '.panel-kept').textContent, 'Staat op je telefoon');
  assert.ok(!one(page, '.choice'), 'no version buttons in quality menu');
  qualBtn.click();

  // Audio & subtitles menu includes embedded tracks AND local /kept/lantern.nl.vtt; selecting it fetches without Bearer token.
  const avBtn = one(page, '.player-right').querySelectorAll('button')[0];
  avBtn.click();
  await waitUntil(() => all(page, '.choice').length >= 3, 'tracks menu rendered');
  const columns = all(page, '.panel-column');
  const subCol = columns.find((c) => c.querySelector('h3')?.textContent === 'Ondertiteling');
  assert.ok(subCol, 'subtitles column rendered');
  const nlSubBtn = subCol.querySelectorAll('.choice').find((b) => b.textContent.includes('Nederlands'));
  assert.ok(nlSubBtn, 'local /kept/ NL subtitle appears in subtitles column');
  nlSubBtn.click();
  await waitUntil(() => localKeptFetches.some((f) => f.pathname === '/kept/lantern.nl.vtt'), 'local vtt fetched');
  const vttFetch = localKeptFetches.find((f) => f.pathname === '/kept/lantern.nl.vtt');
  assert.equal(vttFetch.headers?.Authorization, undefined, '/kept/ subtitle fetch sends NO Authorization header');
  // Cue renders at time 5s.
  app.emit('time', { currentTime: 5, duration: 8520 });
  await waitUntil(() => (one(page, '.player-words')?.textContent ?? '').includes('Lokale ondertitel'), 'local VTT cue rendered');

  // Playing a kept episode straight from Home / "Verder kijken" also opens locally with no loading screen and no search.
  svc.state.playStarts.length = 0;
  const homeApp = createPretendApp({ keptList: [makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', profile: 'maple-nora' })] });
  const homeBoot = await boot('/home', { view: 'phone', profile: 'maple-nora', lang: 'nl', app: homeApp });
  await waitUntil(() => Boolean(one(homeBoot.page, '.hero')), 'home Continue watching hero rendered');
  const heroPlay = one(homeBoot.page, '.slide').querySelector('.btn-main');
  assert.ok(heroPlay, 'Continue watching hero play button present');
  heroPlay.click();
  await waitUntil(() => homeApp.loads().length === 1, 'kept episode starts locally from Continue watching');
  assert.ok(!one(homeBoot.page, '.loading'), 'no loading screen from Continue watching');
  assert.equal(homeApp.loads()[0].kept, 'series-2002:1:2');
  assert.equal(svc.state.playStarts.filter((p) => !p.body.kept && !p.body.early).length, 0, 'no ordinary search started');
});

test('7b. Slow companion (>700 ms): ignored when phone knows a place (reports still work), applied when phone knows no place at all', async (t) => {
  // Part 1: phone already knows a place (300s) -> slow companion (>700 ms) with place_at: 0.15 (900s) must NOT jump!
  const gate1 = deferred();
  svc.state.keptPlayPlan = async () => {
    await gate1.promise;
    return { place_at: 0.15 };
  };
  const now = realNow();
  const storedPlace = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', position_ms: 300_000, duration_ms: 6_000_000, at_ms: now - 30_000 }],
  });
  const kept1 = makeKeptMovie({ id: 'movie-2001' });
  t.mock.timers.enable({ apis: ['Date'], now });

  const b1 = await boot('/play/movie-2001', {
    view: 'phone',
    stored: { 'couch-keep-places': storedPlace },
    app: createPretendApp({ keptList: [kept1] }),
  });
  await waitUntil(() => b1.app.loads().length === 1, 'starts immediately at local place');
  assert.equal(b1.app.loads()[0].startTime, 300, 'opened at phone known place 300s');
  b1.app.emit('time', { currentTime: 305, duration: 6000 });
  b1.app.emit('state', { state: 'playing' });

  // Advance Date past 700 ms window before companion responds.
  await waitUntil(() => svc.state.playStarts.some((p) => p.body.kept === true), 'companion request in flight');
  t.mock.timers.setTime(now + 900);
  gate1.resolve();
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'late companion still sends start report');
  assert.ok(!b1.app.seeks().includes(900), 'late companion place_at does NOT override known phone place');

  // Part 2: phone knows NO place at all (0s) -> late companion (>700 ms) place_at: 0.10 (600s) DOES count!
  svc.state.playStarts.length = 0;
  svc.state.reports.length = 0;
  const gate2 = deferred();
  svc.state.keptPlayPlan = async () => {
    await gate2.promise;
    return { place_at: 0.1 };
  };
  const b2 = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ keptList: [kept1] }),
  });
  await waitUntil(() => b2.app.loads().length === 1, 'starts immediately at 0s');
  assert.equal(b2.app.loads()[0].startTime, 0);
  b2.app.emit('time', { currentTime: 2, duration: 6000 });
  b2.app.emit('state', { state: 'playing' });

  await waitUntil(() => svc.state.playStarts.some((p) => p.body.kept === true), 'companion 2 in flight');
  t.mock.timers.setTime(Date.now() + 1200);
  gate2.resolve();
  await waitUntil(() => b2.app.seeks().includes(600), 'late companion place_at counts when phone knew no place at all');
});

test('7c. KEPT_GONE error falls back seamlessly to ordinary online play from the same second', async () => {
  const { page, app } = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => app.loads().length === 1, 'initial kept load');
  app.emit('time', { currentTime: 245, duration: 6000 });
  app.emit('state', { state: 'playing' });

  // File disappeared from gallery -> Android emits KEPT_GONE.
  app.emit('error', { code: 'KEPT_GONE', message: 'missing' });

  // Falls back to ordinary online play starting from second 245!
  await waitUntil(() => app.loads().length === 2, 'fallback ordinary stream load');
  const onlineStart = svc.state.playStarts.find((p) => p.titleId === 'movie-2001' && !p.body.kept && !p.body.keep);
  assert.ok(onlineStart, 'ordinary online POST /api/play started');
  assert.match(app.loads()[1].url, /^https:\/\/cdn\.example\/ok\//, 'loads online stream URL');
  assert.equal(app.loads()[1].kept, undefined, 'no kept key on fallback load');
  assert.equal(app.loads()[1].startTime, 245, 'resumes at the exact same second (245s)');
  assert.equal(keep.stateOf('movie-2001').state, 'idle', 'gone item removed from kept state');
  assert.ok(one(page, '.player'), 'player stays open seamlessly');
});

// 8. Offline places kept & flushed (survives first failure) + offline next ---

test('8. Offline places saved locally and flushed via POST /api/places (kept on first failure, forgotten on 200), and offline Next episode picks next kept episode only', async () => {
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog' });
  const ep3 = makeKeptEpisode({ s: 1, e: 3, episodeName: 'Bell Buoy' });
  const app = createPretendApp({ online: false, keptList: [ep1, ep3] });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });

  const { page } = await boot('/play/series-2002/1/1', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session },
    app,
  });

  await waitUntil(() => app.loads().length === 1, 'offline kept episode loaded');
  assert.equal(app.loads()[0].kept, 'series-2002:1:1');
  assert.equal(svc.state.playStarts.length, 0, 'zero network play requests while offline');

  // Watch to 1234s of 2600s and pause -> offline place saved locally.
  app.emit('time', { currentTime: 1234, duration: 2600 });
  app.emit('state', { state: 'playing' });
  app.emit('state', { state: 'paused' });
  await flush();

  const savedPlaces = keep.readOfflinePlaces('maple-nora');
  assert.equal(savedPlaces.length, 1);
  assert.equal(savedPlaces[0].id, 'series-2002');
  assert.equal(savedPlaces[0].season, 1);
  assert.equal(savedPlaces[0].episode, 1);
  assert.equal(savedPlaces[0].position_ms, 1234000);
  assert.equal(savedPlaces[0].duration_ms, 2600000);

  // Next episode button offline jumps straight to S1E3 (skipping unkept S1E2)!
  const nextBtn = one(page, '.player-left').querySelectorAll('button').find((b) => b.getAttribute('aria-label') === 'Next episode');
  assert.ok(nextBtn && !nextBtn.hasAttribute('disabled'), 'next button enabled for next kept episode');
  nextBtn.click();
  await waitUntil(() => app.loads().length === 2, 'jumped to S1E3');
  assert.equal(app.loads()[1].kept, 'series-2002:1:3', 'next episode picks next kept episode on phone');

  // On S1E3 (last kept episode): no next episode button!
  await flush();
  const nextAfter = one(page, '.player-left').querySelectorAll('button').find((b) => b.getAttribute('aria-label') === 'Next episode');
  assert.ok(!nextAfter || nextAfter.hasAttribute('disabled'), 'no next episode after last kept episode');

  // Leave player, then come back online with first /api/places attempt failing (500) and second succeeding (200).
  page.press('Escape');
  await flush();
  let placesTries = 0;
  svc.state.placesPlan = async () => {
    placesTries += 1;
    if (placesTries === 1) return { status: 500, body: { error: 'internal' } };
    return { status: 200, body: { taken: 1, older: 0 } };
  };

  app.setOnline(true);
  await waitUntil(() => placesTries === 1, 'first /api/places try happened');
  await waitMs(40);
  assert.equal(keep.readOfflinePlaces('maple-nora').length, 1, 'places are NOT forgotten when first try fails');
  assert.equal(svc.state.placesRequests.length, 0, 'failed try did not succeed');

  // Visibility return triggers retry -> second try succeeds -> places forgotten!
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  await waitUntil(() => svc.state.placesRequests.length === 1, 'second /api/places try succeeded');
  await waitUntil(() => keep.readOfflinePlaces('maple-nora').length === 0, 'places forgotten after 200 answer');

  const sent = svc.state.placesRequests[0];
  assert.equal(sent.profile, 'maple-nora');
  assert.equal(sent.places.length, 1);
  assert.equal(sent.places[0].id, 'series-2002');
  assert.equal(sent.places[0].season, 1);
  assert.equal(sent.places[0].episode, 1);
  assert.equal(sent.places[0].position_ms, 1234000);
  assert.equal(sent.places[0].duration_ms, 2600000);
});

// 9. Offline from start-up (last chosen person) & going offline later --------

test('9. Offline from start-up uses last chosen person, shows only "Op je telefoon" + banner, offline title page from info with kept episodes only; later the page stays until the next step', async () => {
  svc.state.awayNetworkDrop = true;
  const miloMovie = makeKeptMovie({ id: 'movie-2001', profile: 'maple-milo', bytes: 1_200_000_000 });
  const miloS1E2 = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', profile: 'maple-milo', bytes: 600_000_000 });
  const miloS2E1 = makeKeptEpisode({ s: 2, e: 1, episodeName: 'Winter Pier', profile: 'maple-milo', bytes: 650_000_000 });
  const noraMovie = makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', profile: 'maple-nora', bytes: 900_000_000 });

  const session = JSON.stringify({ profileId: 'maple-milo', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
  const { page, app } = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session, 'couch-lang': 'nl' },
    app: createPretendApp({ online: false, keptList: [miloMovie, miloS1E2, miloS2E1, noraMovie] }),
  });

  await waitUntil(() => Boolean(one(page, '.keep-offline')), 'offline banner shown');
  assert.equal(store.profileId, 'maple-milo', 'uses last chosen person on this phone');
  assert.equal(one(page, '.keep-offline').textContent, 'Geen internet. Dit staat op je telefoon.');
  assert.ok(!one(page, '.away-bar'), 'no away bar in offline kept mode');
  assert.ok(!one(page, '.tabs'), 'no bottom navigation tabs while offline');
  assert.ok(!one(page, '.who'), 'no profile picker screen while offline');

  const cards = one(page, '.keep-row').querySelectorAll('.card');
  assert.equal(cards.length, 2, 'only Milo kept titles shown');
  assert.ok(cards.some((c) => c.dataset.id === 'series-2002'));
  assert.ok(cards.some((c) => c.dataset.id === 'movie-2001'));

  // Open kept series title page offline (built from info, only kept seasons/episodes, no internet buttons).
  cards.find((c) => c.dataset.id === 'series-2002').click();
  await waitUntil(() => Boolean(one(page, '.phone-title')), 'offline title page rendered');
  const s1Eps = all(page, '.episode');
  assert.equal(s1Eps.length, 1, 'Season 1 shows only the 1 kept episode (E2)');
  assert.ok(s1Eps[0].textContent.includes('Low Tide'));

  // Switch to Season 2 -> shows only S2E1!
  const seasonPick = one(page, '.season-pick');
  assert.ok(seasonPick, 'season picker shown for 2 kept seasons');
  assert.equal(seasonPick.querySelectorAll('option').length, 2, 'only seasons with kept episodes listed');
  seasonPick.value = '2';
  seasonPick.fire('change');
  await flush();
  const s2Eps = all(page, '.episode');
  assert.equal(s2Eps.length, 1, 'Season 2 shows only the 1 kept episode (E1)');
  assert.ok(s2Eps[0].textContent.includes('Winter Pier'));

  // No internet-only buttons (trailer, save, watched, dislike) or similar row!
  const textBtns = one(page, '.title-text').querySelectorAll('button');
  assert.equal(textBtns.length, 1, 'only Play button in offline series title header');
  assert.ok(!one(page, '.title-buttons'), 'no secondary online action buttons on offline series');
  assert.ok(!one(page, '.row'), 'no similar titles row while offline');

  // Pressing Play starts kept episode immediately!
  textBtns[0].click();
  await waitUntil(() => app.loads().length === 1, 'offline Play starts kept episode');
  assert.equal(app.loads()[0].kept, 'series-2002:1:2');

  // Also test going offline LATER from an online session via online event AND source.onStatus(true).
  svc.state.awayNetworkDrop = false;
  const onlineBoot = await boot('/home', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' })] }),
  });
  await waitUntil(() => Boolean(one(onlineBoot.page, '.tabs')), 'online home rendered');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/health'), 'health ready');

  // The line drops while somebody looks around: the page stays, with one line on top.
  let homeStill = null;
  await waitUntil(() => { // the first page is drawn once more when the answer of Couch is there
    const now = one(onlineBoot.page, '.phone-page');
    const isSettled = now && now === homeStill && !now.classList.contains('is-entering');
    homeStill = now;
    return isSettled;
  }, 'home stands still');
  await waitMs(60);
  homeStill = one(onlineBoot.page, '.phone-page');
  onlineBoot.app.setOnline(false);
  await waitUntil(() => Boolean(one(onlineBoot.page, '.away-bar')), 'one line on top');
  assert.equal(one(onlineBoot.page, '.phone-page'), homeStill, 'the page itself is not touched');
  assert.ok(one(onlineBoot.page, '.tabs'), 'nor the buttons at the bottom');
  assert.ok(!one(onlineBoot.page, '.keep-offline'));

  // Back within a moment: the line goes, and still nothing else.
  onlineBoot.app.setOnline(true);
  await waitUntil(() => !one(onlineBoot.page, '.away-bar'), 'the line goes');
  assert.equal(one(onlineBoot.page, '.phone-page'), homeStill);

  // Gone again, and now a step to another page: that one is what is on the phone.
  onlineBoot.app.setOnline(false);
  await waitUntil(() => Boolean(one(onlineBoot.page, '.away-bar')), 'the line again');
  all(onlineBoot.page, '.tab')[1].click();
  await waitUntil(() => Boolean(one(onlineBoot.page, '.keep-offline')), 'the next step leads to what is on the phone');
  assert.ok(!one(onlineBoot.page, '.tabs'), 'tabs hidden when offline');
  assert.ok(!one(onlineBoot.page, '.away-bar'), 'its own sentence is enough');

  // Internet again, but Couch only counts once it answers.
  svc.state.awayNetworkDrop = true;
  onlineBoot.app.setOnline(true);
  await waitMs(150);
  assert.ok(one(onlineBoot.page, '.keep-offline'), 'no answer yet, so nothing changes');
  svc.state.awayNetworkDrop = false;
  await waitUntil(() => Boolean(one(onlineBoot.page, '.tabs')), 'returned to online Couch', 5000);

  // A question that fails while there is internet is only a bad moment.
  svc.state.away = true;
  await walkUntil(onlineBoot.page, () => Boolean(one(onlineBoot.page, '.away-bar')), 'only the line');
  assert.ok(!one(onlineBoot.page, '.keep-offline'));
  assert.ok(one(onlineBoot.page, '.tabs'));
  svc.state.away = false;
});

test('9b. Couch cannot be reached from the start although the phone has internet: what is on the phone, and the ordinary Couch as soon as it answers', async () => {
  svc.state.awayNetworkDrop = true;
  const { page } = await boot('/home', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' })] }),
  });
  await waitUntil(() => Boolean(one(page, '.keep-offline')), 'what is on the phone');
  svc.state.awayNetworkDrop = false;
  await waitUntil(() => Boolean(one(page, '.tabs')), 'Couch by itself', 5000);
  assert.ok(!one(page, '.keep-offline'));
});

test('9c. Nothing on the phone: without internet everything is as it was before', async () => {
  const { page, app } = await boot('/home', { view: 'phone', lang: 'nl', app: createPretendApp({ online: true, keptList: [] }) });
  await waitUntil(() => Boolean(one(page, '.tabs')), 'home');
  app.setOnline(false);
  svc.state.away = true;
  await walkUntil(page, () => Boolean(one(page, '.away-bar')), 'the line');
  assert.ok(one(page, '.tabs'));
  assert.ok(!one(page, '.keep-offline'));
  svc.state.away = false;
});

test('9d. A film that plays from the phone gets no line on top when the connection drops; the page behind it does', async () => {
  const { page, app } = await boot('/title/movie-2001', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' })] }),
  });
  await waitUntil(() => Boolean(one(page, '.btn-main')), 'the page of the film');
  one(page, '.btn-main').click();
  await waitUntil(() => app.loads().length === 1, 'the film from the phone');
  app.emit('time', { currentTime: 120, duration: 6000 });
  app.emit('state', { state: 'playing' });
  await waitMs(50);
  svc.state.awayNetworkDrop = true;
  app.setOnline(false);
  await waitMs(150);
  assert.ok(one(page, '.player'), 'the film goes on');
  assert.ok(!one(page, '.away-bar'), 'no line over the film');
  svc.state.awayNetworkDrop = false;
});

test('9e. The screen of the phone that goes off with a film on it goes into the logbook, with who let it', async () => {
  const { page, app } = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => app.loads().length === 1, 'the film from the phone');
  app.emit('time', { currentTime: 120, duration: 6000 });
  app.emit('state', { state: 'playing' });
  app.emit('dark', { playback: 'paused', held: false });
  app.emit('dark', { playback: 'playing', held: true });
  const dark = diary.entries().filter((e) => e.kind === 'step' && e.what === 'dark').map((e) => `${e.screen} ${e.id}`);
  assert.deepEqual(dark.slice(-2), ['play paused.free', 'play playing.held']);
  assert.ok(one(page, '.player'), 'and nothing else happens');
});

// 10. Back online during a film or menu never disturbs -----------------------

test('10. Back online during a film or an open menu never disturbs; returns to ordinary Couch once film/menu closes', async () => {
  const keptMovie = makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' });
  const app = createPretendApp({ online: false, keptList: [keptMovie] });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });

  // Part A: back online WHILE a film is playing.
  const { page } = await boot('/play/movie-2001', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session },
    app,
  });
  await waitUntil(() => app.loads().length === 1, 'kept movie playing offline');
  app.emit('time', { currentTime: 120, duration: 6000 });
  app.emit('state', { state: 'playing' });

  app.setOnline(true);
  await waitMs(120);
  assert.ok(one(page, '.player'), 'player stays open and uninterrupted when internet comes back');
  assert.ok(!one(page, '.tabs'), 'does not redraw behind/over the player');

  // Close the film -> automatically returns to ordinary online Couch!
  page.press('Escape');
  await waitUntil(() => Boolean(one(page, '.tabs')), 'returns to ordinary Couch with tabs after leaving film');
  assert.ok(!one(page, '.keep-offline'), 'offline banner gone');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/profiles'), 'Part A background refresh settles');

  // Part B: back online WHILE a menu (ask) is open.
  const app2 = createPretendApp({ online: false, keptList: [keptMovie] });
  const b2 = await boot('/title/movie-2001', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session },
    app: app2,
  });
  await waitUntil(() => Boolean(one(b2.page, '.btn-keep')), 'offline movie title open');
  one(b2.page, '.btn-keep').click();
  await waitUntil(() => Boolean(one(b2.page, '.ask')), 'remove menu open');

  app2.setOnline(true);
  await waitMs(120);
  assert.ok(one(b2.page, '.ask'), 'open menu is NOT disturbed when internet comes back');

  // Dismiss menu -> returns to ordinary online Couch automatically!
  b2.page.press('Escape');
  await waitUntil(() => Boolean(one(b2.page, '.tabs')), 'returns to ordinary Couch after menu closes');
});

// 11. files.json release manifest --------------------------------------------

test('11. files.json beside version.json: exact schema, index.html as "/", excludes faces/art/data/t56/app/demo/old, written before version.json', () => {
  const dir = mkdtempSync(join(tmpdir(), 'couch-keep32-files-'));
  try {
    cpSync(new URL('../site', import.meta.url), dir, { recursive: true });
    // Add excluded runtime directories & artifacts to verify they stay out of files.json.
    mkdirSync(join(dir, 'avatars'), { recursive: true });
    mkdirSync(join(dir, 'app'), { recursive: true });
    mkdirSync(join(dir, 't56'), { recursive: true });
    writeFileSync(join(dir, 'avatars', 'other-person.png'), 'not-in-manifest');
    writeFileSync(join(dir, 'app', 'couch-1.7.apk'), 'apk-bytes');
    writeFileSync(join(dir, 'tv.apk'), 'tv-apk');
    writeFileSync(join(dir, 't56', 'main.js'), 'legacy');

    const { build, release } = writeVersion(dir);
    const version = JSON.parse(readFileSync(join(dir, 'version.json'), 'utf8'));
    const manifest = JSON.parse(readFileSync(join(dir, 'files.json'), 'utf8'));

    assert.equal(version.release, release);
    assert.equal(version.build, build);
    assert.equal(manifest.build, build);
    // The app compares this name only: the same number with other files (after going back a release) must be a new name.
    assert.equal(manifest.release, `${release}-${build}`);
    assert.ok(Array.isArray(manifest.files) && manifest.files.length > 20, 'manifest lists release files');

    const paths = manifest.files.map((f) => f.path);
    assert.ok(paths.includes('/'), 'index.html is listed as "/"');
    assert.ok(!paths.includes('/index.html'), 'index.html is not duplicated as /index.html');
    assert.ok(paths.includes('/js/main.js'), 'includes js/main.js');
    assert.ok(paths.includes('/js/keep.js'), 'includes js/keep.js');
    assert.ok(paths.includes('/js/phone.js'), 'includes js/phone.js');
    assert.ok(paths.includes('/css/phone.css'), 'includes css/phone.css');
    assert.ok(paths.includes('/lang/nl.json'), 'includes lang/nl.json');
    assert.ok(paths.includes('/lang/en.json'), 'includes lang/en.json');

    // Exclusions
    for (const p of paths) {
      assert.ok(!p.startsWith('/avatars/'), `excludes avatars/: ${p}`);
      assert.ok(!p.startsWith('/assets/avatars/'), `excludes assets/avatars/: ${p}`);
      assert.ok(!p.startsWith('/art/'), `excludes art/: ${p}`);
      assert.ok(!p.startsWith('/data/'), `excludes data/: ${p}`);
      assert.ok(!p.startsWith('/t56/'), `excludes t56/: ${p}`);
      assert.ok(!p.startsWith('/app/'), `excludes app/: ${p}`);
      assert.ok(!p.endsWith('.apk'), `excludes .apk: ${p}`);
      assert.notEqual(p, '/version.json', 'excludes version.json');
      assert.notEqual(p, '/files.json', 'excludes files.json');
      assert.notEqual(p, '/js/demo.js', 'excludes js/demo.js');
      assert.notEqual(p, '/js/old.js', 'excludes js/old.js');
    }

    // Verify exact bytes and sha256 on every entry.
    for (const entry of manifest.files) {
      assert.match(entry.sha256, /^[0-9a-f]{64}$/, `valid sha256 for ${entry.path}`);
      const diskPath = join(dir, entry.path === '/' ? 'index.html' : entry.path.slice(1));
      const buf = readFileSync(diskPath);
      assert.equal(entry.bytes, buf.length, `exact byte length for ${entry.path}`);
      assert.equal(entry.sha256, createHash('sha256').update(buf).digest('hex'), `exact sha256 for ${entry.path}`);
    }

    // Recomputing build after files.json exists gives the exact same build hash.
    assert.equal(computeBuild(dir), build, 'files.json excluded from build hash');

    // Verify stamp.mjs CLI and publish.sh write files.json before version.json.
    const stampSrc = readFileSync(new URL('../scripts/stamp.mjs', import.meta.url), 'utf8');
    assert.ok(stampSrc.indexOf('writeFileSync(filesPath') < stampSrc.indexOf('writeFileSync(outPath'), 'stamp.mjs writes files.json before version.json');
    const publishSrc = readFileSync(new URL('../scripts/publish.sh', import.meta.url), 'utf8');
    assert.ok(publishSrc.lastIndexOf('files.json"') < publishSrc.lastIndexOf('version.json"'), 'publish.sh copies files.json before version.json');
    assert.match(publishSrc, /--exclude=\/files\.json/, 'publish.sh excludes files.json from bulk rsync');

    // CLI smoke test produces valid files.json too.
    execFileSync(process.execPath, [new URL('../scripts/stamp.mjs', import.meta.url).pathname, dir]);
    assert.equal(JSON.parse(readFileSync(join(dir, 'files.json'), 'utf8')).build, build);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// Repairs (R1–R16) -------------------------------------------------

test('Progress ticks only touch rings; "Op je telefoon" and offline episode list patch in place, never under open menu, preserving scroll', async () => {
  // Part A: Online My list — progress ticks do not redraw, finishing under an open menu waits until close, only .keep-row updates, scroll stays.
  const done1 = makeKeptMovie({ id: 'movie-2001', state: 'done', added_ms: realNow() - 60_000 });
  const coming2 = makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', state: 'coming', bytes: 900_000_000, got: 100_000_000, added_ms: realNow() - 10_000 });
  const { page, app } = await boot('/saved', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ keptList: [done1, coming2] }),
  });
  await waitUntil(() => Boolean(one(page, '.keep-row')) && Boolean(one(page, '.wall')), 'saved page rendered');
  const scroller = one(page, '.phone-me');
  const wall = one(page, '.wall');
  const keepRow = one(page, '.keep-row');
  const keepTrack = keepRow.querySelector('.track');
  scroller.scrollTop = 240;
  keepTrack.scrollLeft = 180;

  // Open context menu via long press / contextmenu on a card.
  wall.querySelector('.card').fire('contextmenu');
  await waitUntil(() => Boolean(one(page, '.ask')), 'context menu opened');

  // Progress ticks arrive while menu is open -> nothing jumps, menu stays intact.
  app.emitKept({ ...coming2, got: 300_000_000 });
  app.emitKept({ ...coming2, got: 600_000_000 });
  await flush();
  assert.ok(one(page, '.ask')?.isConnected, 'open menu survives progress ticks');
  assert.equal(one(page, '.phone-me'), scroller, 'page scroller not replaced');
  assert.equal(one(page, '.wall'), wall, 'saved wall not replaced');
  assert.equal(one(page, '.keep-row'), keepRow, 'keep-row not replaced on progress tick');
  assert.equal(scroller.scrollTop, 240, 'page scroll kept');
  assert.equal(keepTrack.scrollLeft, 180, 'row scroll kept');

  // Download finishes while menu is STILL open -> deferred until menu closes.
  app.emitKept({ ...coming2, state: 'done', got: 900_000_000 });
  await flush();
  assert.ok(one(page, '.ask')?.isConnected, 'open menu survives done event');
  assert.equal(one(page, '.keep-row'), keepRow, 'keep-row waits while menu is open');
  assert.equal(keepRow.querySelectorAll('.card').length, 1);

  // Close menu -> ONLY .keep-row updates, page and wall untouched, row scroll kept, and long-press still works!
  page.press('Escape');
  await flush();
  assert.ok(!one(page, '.ask'), 'menu closed');
  assert.equal(one(page, '.phone-me'), scroller, 'whole page never replaced');
  assert.equal(one(page, '.wall'), wall, 'other sections untouched');
  assert.equal(scroller.scrollTop, 240, 'page scroll preserved');
  const updatedRow = one(page, '.keep-row');
  assert.equal(updatedRow.querySelectorAll('.card').length, 2, 'newly finished title appears in Op je telefoon');
  assert.equal(updatedRow.querySelector('.track').scrollLeft, 180, 'row scrollLeft preserved');
  wall.querySelector('.card').fire('contextmenu');
  await waitUntil(() => Boolean(one(page, '.ask')), 'long-press still works cleanly after update');
  page.press('Escape');
  await flush();

  // Part B: Offline series episode list — same rule: never under open menu, patches only .season, preserves scroll.
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog' });
  const ep2 = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide' });
  const ep3 = makeKeptEpisode({ s: 1, e: 3, episodeName: 'Bell Buoy' });
  const otherComing = makeKeptMovie({ id: 'movie-2004', state: 'coming', got: 100_000_000 });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
  const off = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session },
    app: createPretendApp({ online: false, keptList: [ep1, ep2, ep3, otherComing] }),
  });
  await waitUntil(() => all(off.page, '.episode').length === 3, 'offline episodes rendered');
  const titleScroller = one(off.page, '.phone-title');
  const titleText = one(off.page, '.title-text');
  const seasonEl = one(off.page, '.season');
  titleScroller.scrollTop = 320;

  all(off.page, '.episode')[0].fire('contextmenu');
  await waitUntil(() => Boolean(one(off.page, '.ask')), 'offline episode menu open');

  // Progress tick on another download does not touch episode list or menu.
  off.app.emitKept({ ...otherComing, got: 400_000_000 });
  await flush();
  assert.ok(one(off.page, '.ask')?.isConnected, 'offline menu survives progress tick');
  assert.equal(one(off.page, '.season'), seasonEl);

  // Removing ep3 while menu is open defers until menu closes, then replaces only .season keeping scrollTop.
  off.app.emitKept({ key: 'series-2002:1:3', state: 'removed' });
  await flush();
  assert.ok(one(off.page, '.ask')?.isConnected, 'offline menu survives kept removal');
  assert.equal(all(off.page, '.episode').length, 3, 'episode list deferred while menu open');

  off.page.press('Escape');
  await flush();
  assert.equal(one(off.page, '.phone-title'), titleScroller, 'title page not replaced');
  assert.equal(one(off.page, '.title-text'), titleText, 'title header not replaced');
  assert.equal(all(off.page, '.episode').length, 2, 'episode list updated after menu closed');
  assert.equal(titleScroller.scrollTop, 320, 'episode scrollTop preserved');
});

test('Offline session never becomes the bottom of ordinary Couch; Home is reachable on reopen within 4h', async () => {
  // Launch offline -> persists couch-session with root stack[0] = saved.
  const kept = makeKeptMovie({ id: 'movie-2001', profile: 'solo-bram' });
  const initialSession = JSON.stringify({ profileId: 'solo-bram', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
  const off = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-device': deviceToken('solo'), 'couch-session': initialSession },
    app: createPretendApp({ online: false, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(off.page, '.keep-offline')), 'offline page shown');
  const savedAfterOffline = off.page.stored.get('couch-session');
  assert.equal(JSON.parse(savedAfterOffline).stack[0].route.name, 'saved', 'offline session wrote saved as stack[0]');

  // Reopen online within 4 hours using that saved session -> must land on Home, and Home tab works!
  const on = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-device': deviceToken('solo'), 'couch-session': savedAfterOffline },
    app: createPretendApp({ online: true, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(on.page, '.phone-home')), 'reopening online opens Home instead of trapped Saved');
  // Go to Saved tab, then tap Home tab -> returns to Home!
  const tabs = all(on.page, '.tab');
  const savedTab = tabs.find((b) => b.textContent.includes('My list'));
  const homeTab = tabs.find((b) => b.textContent.includes('Home'));
  savedTab.click();
  await waitUntil(() => Boolean(one(on.page, '.phone-me')), 'navigated to Saved');
  homeTab.click();
  await waitUntil(() => Boolean(one(on.page, '.phone-home')), 'Home tab reaches Home');

  // Deeper offline stack [saved, title] reopened online -> opens title, and Back reaches Home (not Saved)!
  const deepSession = JSON.stringify({
    profileId: 'solo-bram',
    stack: [{ route: { name: 'saved' }, snap: null }, { route: { name: 'title', id: 'movie-2001' }, snap: null }],
    titleId: 'movie-2001',
    at: realNow() - 60_000,
  });
  const onDeep = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-device': deviceToken('solo'), 'couch-session': deepSession },
    app: createPretendApp({ online: true, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(onDeep.page, '.phone-title')), 'deep session opens title');
  onDeep.page.press('Escape');
  await waitUntil(() => Boolean(one(onDeep.page, '.phone-home')), 'Back from title reaches Home, never offline Saved');
});

test('Places rule: stale local place (>10 min) never overrides service (even slow or finished place_at: null); fresh (<10 min) wins', async (t) => {
  const now = realNow();
  t.mock.timers.enable({ apis: ['Date'], now });
  const kept = makeKeptMovie({ id: 'movie-2001' });

  // Part A: 3-day-old local place (600s) + slow companion (>700ms) with TV progress 0.55 (3300s) -> starts at 0, jumps to 3300s!
  const stalePlaces = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', at: 600, total: 6000, t: now - 3 * 24 * 60 * 60 * 1000 }],
  });
  const gateSlow = deferred();
  svc.state.keptPlayPlan = async () => {
    await gateSlow.promise;
    return { place_at: 0.55 };
  };
  const b1 = await boot('/play/movie-2001', {
    view: 'phone',
    stored: { 'couch-places': stalePlaces },
    app: createPretendApp({ keptList: [kept] }),
  });
  await waitUntil(() => b1.app.loads().length === 1, 'kept movie opened');
  assert.equal(b1.app.loads()[0].startTime, 0, 'days-old local place is not used ahead of service');
  b1.app.emit('time', { currentTime: 1, duration: 6000 });
  b1.app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.playStarts.some((p) => p.body.kept === true), 'companion in flight');
  t.mock.timers.setTime(now + 950);
  gateSlow.resolve();
  await waitUntil(() => b1.app.seeks().some((s) => Math.abs(s - 3300) < 1), 'slow companion TV place applied because phone had no fresh/unsent place');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent');
  assert.equal(svc.state.reports.find((r) => r.event === 'start').position_ms, 3300_000, 'start report carries TV place');

  // Part B: Film finished on TV (place_at: null) while stale cached Home progress had 0.30 -> seeks back to 0 within 700ms!
  svc.state.playStarts.length = 0;
  svc.state.reports.length = 0;
  svc.state.keptPlayPlan = async () => ({ place_at: null });
  const b2 = await boot('/home', {
    view: 'phone',
    stored: { 'couch-places': stalePlaces },
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' })] }),
  });
  await waitUntil(() => Boolean(one(b2.page, '.hero')), 'home loaded with movie-2003 in Continue watching (0.62)');
  // Open kept movie-2003 via slide Play (store.progress has 0.62 from Home, service playStart returns place_at: null!).
  const slide2003 = all(b2.page, '.slide').find((s) => s.textContent.includes('Northbound Signal')) ?? all(b2.page, '.slide')[1];
  slide2003.querySelector('.btn-main').click();
  await waitUntil(() => b2.app.loads().length === 1, 'kept movie-2003 opened');
  assert.ok(b2.app.loads()[0].startTime > 0, 'opened initially from cached Continue watching progress');
  b2.app.emit('time', { currentTime: b2.app.loads()[0].startTime, duration: 6600 });
  b2.app.emit('state', { state: 'playing' });
  await waitUntil(() => b2.app.seeks().includes(0), 'companion place_at: null resets playback to 0:00');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent at 0');
  assert.equal(svc.state.reports.find((r) => r.event === 'start').position_ms, 0, 'finished-elsewhere film reports 0');

  // Part C: Fresh local place (<10 min, 1200s) comes BEFORE service place_at (0.10 = 600s)!
  svc.state.playStarts.length = 0;
  svc.state.reports.length = 0;
  svc.state.keptPlayPlan = async () => ({ place_at: 0.1 });
  const freshPlaces = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', at: 1200, total: 6000, t: Date.now() - 2 * 60 * 1000 }],
  });
  const b3 = await boot('/play/movie-2001', {
    view: 'phone',
    stored: { 'couch-places': freshPlaces },
    app: createPretendApp({ keptList: [kept] }),
  });
  await waitUntil(() => b3.app.loads().length === 1, 'opened with fresh local place');
  assert.equal(b3.app.loads()[0].startTime, 1200, 'fresh local place (<10 min) used immediately');
  b3.app.emit('time', { currentTime: 1200, duration: 6000 });
  b3.app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent');
  assert.ok(!b3.app.seeks().includes(600), 'service place does not override fresh (<10 min) phone place');
});

test('Unsent offline places flush BEFORE kept:true playStart, and offline pagehide never writes couch-stops', async () => {
  // Part A: Yesterday's unsent offline place (600s) must be flushed via POST /api/places BEFORE POST /api/play { kept: true },
  // so the service keeps TV's newer 3000s (0.50) and returns it to the phone.
  const now = realNow();
  const yesterday = now - 24 * 60 * 60 * 1000;
  const cachedProfiles = JSON.stringify({
    household: 'maple',
    images: IMAGES_PREFIX,
    has_live_tv: false,
    profiles: [{
      id: 'maple-nora',
      name: 'Nora',
      is_locked: false,
      settings: { language: 'en', trailers: true, ask_after: 3, audio: ['original'], subtitles: ['en'], subtitles_on: true, subtitle_size: 'medium' },
    }],
  });
  const cachedHealth = JSON.stringify({ can: ['watched', 'history', 'shown', 'dislike', 'diary', 'place', 'next', 'keep'] });
  const unsentPlaces = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', position_ms: 600_000, duration_ms: 6_000_000, at_ms: yesterday }],
  });
  const oldLocal = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', at: 600, total: 6000, t: yesterday }],
  });

  // Delay /api/profiles so playback starts BEFORE background refresh settles, and record request order!
  const order = [];
  const profilesGate = deferred();
  testFetchHook = async (urlStr, pathname, init, pass) => {
    if (pathname === '/api/profiles') {
      await profilesGate.promise;
      return pass();
    }
    return undefined;
  };
  svc.state.placesPlan = async () => {
    order.push('places');
    return { status: 200, body: { taken: 0, older: 1 } };
  };
  svc.state.keptPlayPlan = async () => {
    order.push('kept-play');
    return { place_at: 0.5 };
  };

  const b1 = await boot('/play/movie-2001', {
    view: 'phone',
    stored: {
      'couch-cache:maple:profiles': cachedProfiles,
      'couch-cache:maple:health': cachedHealth,
      'couch-keep-places': unsentPlaces,
      'couch-places': oldLocal,
    },
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => b1.app.loads().length === 1, 'kept movie opened immediately');
  b1.app.emit('time', { currentTime: 600, duration: 6000 });
  b1.app.emit('state', { state: 'playing' });
  await waitUntil(() => order.includes('kept-play'), 'companion playStart completed');
  assert.deepEqual(order, ['places', 'kept-play'], 'POST /api/places finishes BEFORE POST /api/play { kept: true }');
  await waitUntil(() => b1.app.seeks().includes(3000), 'phone moves to TV newer 50:00 place');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent');
  assert.equal(svc.state.reports.find((r) => r.event === 'start').position_ms, 3000_000, 'start report does not overwrite TV place with old offline place');
  profilesGate.resolve();
  await flush();

  // Part A2: the same with a slow line. The film has been playing from 10:00 for seconds when the 50:00 of the TV comes in: it still counts.
  svc.state.reports.length = 0;
  order.length = 0;
  const slowPlaces = deferred();
  svc.state.placesPlan = async () => {
    order.push('places');
    await slowPlaces.promise;
    return { status: 200, body: { taken: 0, older: 1 } };
  };
  const slow = await boot('/play/movie-2001', {
    view: 'phone',
    stored: {
      'couch-cache:maple:profiles': cachedProfiles,
      'couch-cache:maple:health': cachedHealth,
      'couch-keep-places': unsentPlaces,
      'couch-places': oldLocal,
    },
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => slow.app.loads().length === 1, 'kept movie opened immediately');
  assert.equal(slow.app.loads()[0].startTime, 600, 'at the place this phone knows');
  slow.app.emit('time', { currentTime: 601, duration: 6000 });
  slow.app.emit('state', { state: 'playing' });
  await waitUntil(() => order.includes('places'), 'the old place is on its way');
  await new Promise((done) => { realTimeout(done, 900); }); // past the 700 ms in which the service may still say where to begin
  slowPlaces.resolve();
  await waitUntil(() => slow.app.seeks().includes(3000), 'the newer place of the TV counts, late or not');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report sent');
  assert.equal(svc.state.reports.find((r) => r.event === 'start').position_ms, 3000_000, 'the place of the TV is not overwritten');

  // Part B: Start kept movie online, switch to airplane mode, watch to 30:00, fire pagehide -> saved in couch-keep-places, NEVER couch-stops!
  testFetchHook = null;
  svc.state.placesPlan = null;
  svc.state.keptPlayPlan = null;
  svc.state.reports.length = 0;
  const b2 = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => b2.app.loads().length === 1, 'movie opened online');
  b2.app.emit('time', { currentTime: 100, duration: 6000 });
  b2.app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'online start sent');

  // Switch to airplane mode mid-film, watch to 1800s (30:00), and unload page!
  b2.app.setOnline(false);
  svc.state.awayNetworkDrop = true;
  b2.app.emit('time', { currentTime: 1800, duration: 6000 });
  b2.page.window.fire('pagehide');
  await flush();

  assert.equal(b2.page.stored.get('couch-stops'), undefined, 'kept film NEVER queues timestamp-less couch-stops on pagehide');
  const saved = keep.readOfflinePlaces('maple-nora');
  assert.equal(saved.length, 1, 'offline place recorded on pagehide');
  assert.equal(saved[0].position_ms, 1800_000);
  assert.ok(Number.isFinite(saved[0].at_ms) && saved[0].at_ms > 0, 'offline place has its own timestamp');
});

test('Kept film applies service audio choice after tracks arrive, only while person has not chosen sound in this film', async () => {
  // Seed saved audio choice 'nl' on service for series-2002.
  const tok = JSON.parse(deviceToken('maple')).token;
  await realFetch(`${svc.origin}/api/choice/series-2002?profile=maple-nora`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${tok}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ audio: 'nl' }),
  });

  // Part A: Tracks arrive BEFORE GET /api/choice resolves -> audio switches to Dutch ('a1') once choice resolves!
  const choiceGateA = deferred();
  testFetchHook = async (urlStr, pathname, init, pass) => {
    if (pathname === '/api/choice/series-2002' && (!init?.method || init.method === 'GET')) {
      await choiceGateA.promise;
      return pass();
    }
    return undefined;
  };
  const b1 = await boot('/play/series-2002/1/2', {
    view: 'phone',
    app: createPretendApp({ keptList: [makeKeptEpisode({ s: 1, e: 2 })] }),
  });
  await waitUntil(() => b1.app.loads().length === 1, 'kept episode loaded');
  b1.app.emit('tracks', {
    audio: [
      { id: 'a0', language: 'en', label: 'English', active: true },
      { id: 'a1', language: 'nl', label: 'Nederlands' },
      { id: 'a2', language: 'fr', label: 'Français' },
    ],
    subtitles: [],
  });
  const audioCalls = (app) => app.calls.filter((c) => c.method === 'setAudioTrack').map((c) => c.id);
  assert.deepEqual(audioCalls(b1.app), ['a0'], 'initial tracks pick default English before choice answers');
  choiceGateA.resolve();
  await waitUntil(() => audioCalls(b1.app).includes('a1'), 'audio switches to Dutch once choice() answers');

  // Part B: Person chooses French ('a2') BEFORE GET /api/choice resolves -> late choice('nl') must NOT override!
  const choiceGateB = deferred();
  testFetchHook = async (urlStr, pathname, init, pass) => {
    if (pathname === '/api/choice/series-2002' && (!init?.method || init.method === 'GET')) {
      await choiceGateB.promise;
      return pass();
    }
    return undefined;
  };
  const b2 = await boot('/play/series-2002/1/2', {
    view: 'phone',
    app: createPretendApp({ keptList: [makeKeptEpisode({ s: 1, e: 2 })] }),
  });
  await waitUntil(() => b2.app.loads().length === 1, 'kept episode loaded (Part B)');
  b2.app.emit('tracks', {
    audio: [
      { id: 'a0', language: 'en', label: 'English', active: true },
      { id: 'a1', language: 'nl', label: 'Nederlands' },
      { id: 'a2', language: 'fr', label: 'Français' },
    ],
    subtitles: [],
  });
  // Open Languages menu and pick French (a2) before choice() resolves.
  one(b2.page, '.player-languages').click();
  await waitUntil(() => all(b2.page, '.choice').some((b) => /French|Français/i.test(b.textContent)), 'audio choices shown');
  all(b2.page, '.choice').find((b) => /French|Français/i.test(b.textContent)).click();
  assert.equal(audioCalls(b2.app).at(-1), 'a2', 'user selected French');

  choiceGateB.resolve();
  await waitMs(60);
  assert.equal(audioCalls(b2.app).at(-1), 'a2', 'late choice() does not override user chosen audio');
  assert.equal(store.me.options.picks['series-2002'].audio, 'fr', 'stored pick keeps user audio choice');
});

test('R5b. The pictures of a DVD inside a film on the phone are not offered there either, which would stop it without internet', async () => {
  svc.state.fileMeta = () => ({ hidden_inside: [0] });
  const { page, app } = await boot('/title/series-2002');
  await waitUntil(() => all(page, '.keep-btn').length === 3, 'keep buttons ready');
  all(page, '.keep-btn').find((b) => b.dataset.key === 'series-2002:1:2').click();
  await waitUntil(() => app.keepCalls().length === 1, 'keep(json) sent to app');

  const kept = makeKeptEpisode({ s: 1, e: 2 });
  kept.info.hiddenInside = app.keepCalls()[0].info.hiddenInside;
  const later = createPretendApp({ online: false, keptList: [kept] });
  await boot('/play/series-2002/1/2', { app: later });
  await waitUntil(() => later.loads().length === 1, 'kept episode loaded');
  later.emit('tracks', { audio: [{ id: 'a0', language: 'en' }], subtitles: [{ id: 's0', index: 0, language: 'en' }, { id: 's1', index: 1, language: 'en' }] });
  assert.deepEqual(later.calls.filter((c) => c.method === 'setSubtitleTrack').map((c) => c.id).filter(Boolean), ['s1']);
});

test('Kept episodes remain visible and playable on series page even when title is in knownTitles without seasons and Couch does not answer', async () => {
  const s2e4 = makeKeptEpisode({ id: 'series-2005', name: 'Winter Clockwork', s: 2, e: 4, episodeName: 'Frost Gear' });
  const s2e5 = makeKeptEpisode({ id: 'series-2005', name: 'Winter Clockwork', s: 2, e: 5, episodeName: 'Spring Coil' });
  const { page, app } = await boot('/home', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ online: true, keptList: [s2e4, s2e5] }),
  });
  await waitUntil(() => Boolean(one(page, '.tabs')) && svc.state.requests.some((r) => r.path.startsWith('/api/home')), 'home loaded online');
  // Now series-2005 is in knownTitles (from Home) WITHOUT seasons and NOT in title cache.
  // Lose reachability to Couch while Wi-Fi stays up (online() === true, keep.isOffline() === false).
  svc.state.awayNetworkDrop = true;
  all(page, '.tab').find((b) => b.textContent.includes('Mijn lijst')).click();
  await waitUntil(() => Boolean(one(page, '.keep-row')), 'saved page shows Op je telefoon');
  const card2005 = one(page, '.keep-row').querySelectorAll('.card').find((c) => c.dataset.id === 'series-2005');
  assert.ok(card2005, 'series-2005 card in Op je telefoon');
  card2005.click();

  await waitUntil(() => Boolean(one(page, '.phone-title')), 'series title page opened');
  const eps = all(page, '.episode');
  assert.equal(eps.length, 2, 'both kept episodes S2 E4 and S2 E5 are immediately visible');
  assert.ok(eps[0].textContent.includes('Frost Gear'));
  assert.ok(eps[1].textContent.includes('Spring Coil'));
  assert.ok(!one(page, '.empty-row'), 'no blank skeleton placeholders hiding kept episodes');

  // Tapping Play starts kept S2 E4 locally!
  one(page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => app.loads().length === 1, 'kept S2 E4 plays locally');
  assert.equal(app.loads()[0].kept, 'series-2005:2:4');
});

test('Going offline mid-episode resolves next and previous dynamically against kept episodes only', async () => {
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog' });
  const ep3 = makeKeptEpisode({ s: 1, e: 3, episodeName: 'Bell Buoy' });
  // Part A: Start S1 E1 online (service nextEpisode = unkept S1 E2), go offline mid-episode -> end picks kept S1 E3!
  const b1 = await boot('/play/series-2002/1/1', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [ep1, ep3] }),
  });
  await waitUntil(() => b1.app.loads().length === 1, 'S1 E1 loaded');
  await waitUntil(() => svc.state.requests.some((r) => r.path.startsWith('/api/next/')), 'online nextEpisode (S1 E2) arrived');
  b1.app.emit('time', { currentTime: 100, duration: 2800 });
  b1.app.emit('state', { state: 'playing' });

  // Switch to airplane mode mid-episode!
  b1.app.setOnline(false);
  svc.state.awayNetworkDrop = true;
  b1.app.emit('ended');
  await waitUntil(() => Boolean(one(b1.page, '.next')), 'NextCard opened for kept S1 E3');
  assert.ok(one(b1.page, '.next').textContent.includes('Bell Buoy'), 'NextCard targets kept S1 E3, not unkept S1 E2');
  one(b1.page, '.next-buttons').querySelector('button').click();
  await waitUntil(() => b1.app.loads().length === 2, 'launched S1 E3 locally');
  assert.equal(b1.app.loads()[1].kept, 'series-2002:1:3');

  // Part A2: the line drops while S1 E2 is already being announced -> the card changes to kept S1 E3 at once.
  svc.state.awayNetworkDrop = false;
  svc.state.requests.length = 0;
  const b1b = await boot('/play/series-2002/1/1', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [ep1, ep3] }),
  });
  await waitUntil(() => b1b.app.loads().length === 1 && svc.state.requests.some((r) => r.path.startsWith('/api/next/')), 'S1 E1 loaded, S1 E2 known');
  await flush();
  b1b.app.emit('time', { currentTime: 100, duration: 2800 });
  b1b.app.emit('state', { state: 'playing' });
  b1b.app.emit('ended');
  await waitUntil(() => Boolean(one(b1b.page, '.next')), 'S1 E2 is announced');
  assert.ok(!one(b1b.page, '.next').textContent.includes('Bell Buoy'));
  b1b.app.setOnline(false);
  svc.state.awayNetworkDrop = true;
  await waitUntil(() => all(b1b.page, '.next').some((card) => card.textContent.includes('Bell Buoy')), 'now S1 E3 is announced, the one that is on the phone');

  // Part B: Start S1 E3 online (initial prev = unkept S1 E2), go offline mid-episode -> Previous jumps to kept S1 E1!
  svc.state.awayNetworkDrop = false;
  const b2 = await boot('/play/series-2002/1/3', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [ep1, ep3] }),
  });
  await waitUntil(() => b2.app.loads().length === 1, 'S1 E3 loaded online');
  b2.app.emit('time', { currentTime: 100, duration: 2800 });
  b2.app.emit('state', { state: 'playing' });
  b2.app.setOnline(false);
  svc.state.awayNetworkDrop = true;

  const prevBtn = one(b2.page, '.player-previous');
  assert.ok(prevBtn && !prevBtn.hasAttribute('disabled'), 'prevBtn stays enabled for kept S1 E1');
  prevBtn.click();
  await waitUntil(() => b2.app.loads().length === 2, 'Previous launched kept S1 E1');
  assert.equal(b2.app.loads()[1].kept, 'series-2002:1:1');

  // Part C: Only S1 E1 kept (no next kept episode), started online (service next = S1 E2), goes offline -> ends cleanly with NO NextCard!
  svc.state.awayNetworkDrop = false;
  svc.state.requests.length = 0;
  const b3 = await boot('/play/series-2002/1/1', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [ep1] }),
  });
  await waitUntil(() => b3.app.loads().length === 1 && svc.state.requests.some((r) => r.path.startsWith('/api/next/')), 'S1 E1 loaded & online nextEpisode arrived');
  b3.app.emit('time', { currentTime: 100, duration: 2800 });
  b3.app.emit('state', { state: 'playing' });
  b3.app.setOnline(false);
  svc.state.awayNetworkDrop = true;
  b3.app.emit('ended');
  await flush();
  assert.ok(!one(b3.page, '.next'), 'no NextCard when next episode is unkept and phone is offline');
  assert.equal(b3.app.loads().length, 1, 'never tries to launch unkept S1 E2');
});

test('No crash during uncached language load when Couch fails before UI mounts', async () => {
  const errors = [];
  const onRej = (err) => errors.push(err);
  process.on('unhandledRejection', onRej);
  try {
    // Keep a movie for Milo while Nora is in couch-session, language 'nl' is NOT pre-registered (earlyLangJob pending!).
    svc.state.langDelayMs = 80;
    svc.state.awayNetworkDrop = true;
    const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
    const { page } = await boot('', {
      view: 'phone',
      omitProfileParam: true,
      stored: { 'couch-lang': 'nl', 'couch-session': session },
      app: createPretendApp({
        online: true,
        keptList: [
          makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora', added_ms: realNow() - 120_000 }),
          makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', profile: 'maple-milo', added_ms: realNow() - 10_000 }),
        ],
      }),
    });
    await waitUntil(() => Boolean(one(page, '.keep-offline')), 'offline page opens cleanly after language wait');
    await waitMs(40);
    assert.equal(errors.length, 0, `no unhandled errors: ${errors.map(String).join('; ')}`);
    assert.equal(store.profileId, 'maple-nora', 'keeps remembered profile from couch-session');
  } finally {
    process.off('unhandledRejection', onRej);
  }
});

test('Connected but silent: with kept items, 5s timeout shows phone list without aborting questions and returns online when they answer; with nothing kept, stays unchanged', async (t) => {
  const startNow = realNow();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: startNow });

  // Part A: Kept movie present; initial /api/profiles, /api/languages, /api/health hang silently.
  const hangGates = [];
  const signals = [];
  testFetchHook = async (urlStr, pathname, init, pass) => {
    if (pathname === '/api/profiles' || pathname === '/api/languages' || pathname === '/api/health') {
      if (init?.signal) signals.push(init.signal);
      const gate = deferred();
      hangGates.push({ pathname, gate, pass });
      return gate.promise;
    }
    return undefined;
  };
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: startNow });
  const b1 = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session },
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' })] }),
  });
  await flush();
  assert.ok(hangGates.some((g) => g.pathname === '/api/profiles'), 'startup profiles request in flight');

  // Before 5 seconds: still waiting, not switched yet.
  t.mock.timers.tick(4900);
  await flush();
  assert.ok(!one(b1.page, '.keep-offline'), 'does not switch to offline before 5 seconds');

  // At 5 seconds: switches to "On your phone" WITHOUT aborting the original questions!
  t.mock.timers.tick(200);
  await flush();
  assert.ok(one(b1.page, '.keep-offline'), 'switches to phone list after 5 seconds');
  assert.ok(signals.every((s) => !s.aborted), 'original startup questions were NOT aborted');

  // Now the original hanging questions finally answer -> ordinary Couch returns by itself!
  testFetchHook = null;
  for (const g of hangGates) g.gate.resolve(await g.pass());
  await waitUntil(() => Boolean(one(b1.page, '.tabs')), 'ordinary Couch returns when original questions answer');
  assert.ok(!one(b1.page, '.keep-offline'), 'offline banner gone');

  // Part B: Nothing kept on phone -> 5 seconds passes, everything stays as it was (no offline takeover).
  const hangGatesB = [];
  testFetchHook = async (urlStr, pathname, init, pass) => {
    if (pathname === '/api/profiles' || pathname === '/api/languages' || pathname === '/api/health') {
      const gate = deferred();
      hangGatesB.push({ pathname, gate, pass });
      return gate.promise;
    }
    return undefined;
  };
  const b2 = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session },
    app: createPretendApp({ online: true, keptList: [] }),
  });
  await flush();
  t.mock.timers.tick(10_000);
  await flush();
  assert.ok(!one(b2.page, '.keep-offline'), 'nothing kept: stays unchanged without offline takeover');
  testFetchHook = null;
  for (const g of hangGatesB) g.gate.resolve(await g.pass());
  await waitUntil(() => all(b2.page, '.card').length > 0, 'nothing kept: the ordinary Couch once they answer');
  await flush();
});

// A line that died without saying so: whatever is asked never gets an answer, and never an error either.
function silentLine() {
  const asked = [];
  testFetchHook = async (urlStr, pathname, init) => {
    if (!pathname.startsWith('/api/')) return undefined;
    asked.push(pathname);
    return new Promise((resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(Object.assign(new Error('given up on'), { name: 'AbortError' })));
    });
  };
  return { asked, knocks: () => asked.filter((path) => path === '/api/health').length };
}

test('R9b. A knock nobody answers does not stop the knocking: Couch is back as soon as it answers', async (t) => {
  const startNow = realNow();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: startNow });
  const line = silentLine();
  const { page } = await boot('/home', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora' })] }),
  });
  await flush();
  t.mock.timers.tick(5000);
  await flush();
  assert.ok(one(page, '.keep-offline'), 'what is on the phone');
  t.mock.timers.tick(1);
  await flush();
  const first = line.knocks();
  t.mock.timers.tick(8000);
  await flush();
  t.mock.timers.tick(3000);
  await flush();
  assert.equal(line.knocks(), first + 1, 'given up on after eight seconds, asked again three seconds later');
  testFetchHook = null;
  t.mock.timers.tick(8000);
  await flush();
  t.mock.timers.tick(15_000);
  await waitUntil(() => Boolean(one(page, '.tabs')), 'the ordinary Couch by itself');
  assert.ok(!one(page, '.keep-offline'));
});

test('R9c. A question nobody answers is given up on after a minute, never before', async (t) => {
  await boot('/home', { view: 'phone' });
  await waitUntil(() => source.hasAnswered(), 'Couch answers');
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: realNow() });
  silentLine();
  let answer = null;
  source.titleDetail('maple-nora', 'movie-2001').then((res) => { answer = res; });
  t.mock.timers.tick(59_000);
  await flush();
  assert.equal(answer, null);
  assert.ok(!source.isAway());
  t.mock.timers.tick(1000);
  await waitUntil(() => answer !== null, 'given up on');
  assert.equal(answer.ok, false);
  assert.equal(answer.away, true);
  assert.ok(source.isAway(), 'the line on top says so');
  testFetchHook = null;
});

test('Throttled address shows keep.later note and retries automatically; after 2 new addresses for same file break within a minute, asks for another file', async (t) => {
  const initialEntry = makeKeptMovie({ id: 'movie-2001', state: 'coming', file: 'movie-2001-fhd-1', got: 400_000_000 });
  const { page, app } = await boot('/title/movie-2001', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ keptList: [initialEntry] }),
  });
  await waitUntil(() => Boolean(one(page, '.btn-keep')) && svc.state.requests.some((r) => r.path === '/api/health'), 'ready');
  await flush();
  earlySearcher.reset();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: realNow() });
  const noteText = () => all(page, '.keep-note').find((n) => !n.hidden)?.textContent ?? '';

  // 1st address break -> refreshes same file (New address #1).
  app.emitKept({ ...initialEntry, state: 'address' });
  await waitUntil(() => app.keepCalls().length === 1, 'new address #1 given');
  assert.equal(svc.state.playStarts.filter((p) => p.body.keep).at(-1).body.file, 'movie-2001-fhd-1');

  // 10s later: New address #1 ALSO breaks -> throttled WITH note under ring, and retry scheduled automatically!
  t.mock.timers.tick(10_000);
  app.emitKept({ ...initialEntry, state: 'address' });
  await flush();
  assert.equal(app.keepCalls().length, 1, 'rate-limited inside 60s');
  assert.equal(noteText(), 'Lukt nu niet. Couch probeert het zo nog eens.', 'ring never stands still without a word under it');

  // Cooldown expires -> scheduled timer retries by itself (no extra event needed!) -> New address #2 for same file.
  t.mock.timers.tick(51_000);
  await waitUntil(() => app.keepCalls().length === 2, 'scheduled retry gives new address #2');
  assert.equal(svc.state.playStarts.filter((p) => p.body.keep).at(-1).body.file, 'movie-2001-fhd-1', 'still tries same file on 2nd new address');

  // 10s later: New address #2 ALSO breaks within a minute -> throttled WITH note under ring!
  t.mock.timers.tick(10_000);
  app.emitKept({ ...initialEntry, state: 'address' });
  await flush();
  assert.equal(app.keepCalls().length, 2, 'rate-limited inside 60s');
  assert.equal(noteText(), 'Lukt nu niet. Couch probeert het zo nog eens.', 'note shown while waiting for retry');

  // Cooldown expires -> now 2 new addresses for the same file broke within a minute -> asks for ANOTHER file (no `file` in body)!
  t.mock.timers.tick(51_000);
  await waitUntil(() => app.keepCalls().length === 3, 'asks for another file automatically');
  const lastKeepReq = svc.state.playStarts.filter((p) => p.body.keep).at(-1);
  assert.equal(lastKeepReq.body.file, undefined, 'after 2 quick breaks on same file, asks service for another file');
});

test('Kept film watched while online when Couch stops answering goes to couch-keep-places with its own time, never couch-stops', async () => {
  const { page, app } = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => app.loads().length === 1, 'kept movie opened');
  app.emit('time', { currentTime: 100, duration: 6000 });
  app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'companion playId assigned & start sent');

  // Couch stops answering while phone still reports online() === true!
  svc.state.awayNetworkDrop = true;
  app.emit('time', { currentTime: 2700, duration: 6000 });
  app.emit('state', { state: 'paused' });
  await waitUntil(() => keep.readOfflinePlaces('maple-nora').length === 1, 'failed pause report saved to couch-keep-places');
  assert.equal(keep.readOfflinePlaces('maple-nora')[0].position_ms, 2700_000);

  // Watch further to 2800s and close player (Back / destroy) -> stop goes to couch-keep-places, NEVER couch-stops!
  app.emit('state', { state: 'playing' });
  app.emit('time', { currentTime: 2800, duration: 6000 });
  page.press('Escape');
  await waitUntil(() => keep.readOfflinePlaces('maple-nora')[0]?.position_ms === 2800_000, 'failed stop saved to couch-keep-places');
  assert.equal(page.stored.get('couch-stops'), undefined, 'kept play NEVER writes to timestamp-less couch-stops');
  assert.ok(Number.isFinite(keep.readOfflinePlaces('maple-nora')[0].at_ms), 'saved with its own timestamp');
});

test('R11b. One report that failed is old news as soon as the next one arrives', async () => {
  const { app } = await boot('/play/movie-2001', {
    view: 'phone',
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2001' })] }),
  });
  await waitUntil(() => app.loads().length === 1, 'kept movie opened');
  app.emit('time', { currentTime: 100, duration: 6000 });
  app.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start sent');

  svc.state.awayNetworkDrop = true;
  app.emit('time', { currentTime: 600, duration: 6000 });
  app.emit('state', { state: 'paused' });
  await waitUntil(() => keep.readOfflinePlaces('maple-nora').length === 1, 'the pause at 10:00 did not arrive: kept on the phone');
  svc.state.awayNetworkDrop = false;
  app.emit('state', { state: 'playing' });
  app.emit('time', { currentTime: 2700, duration: 6000 });
  app.emit('state', { state: 'paused' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause' && r.position_ms === 2700_000), 'the pause at 45:00 arrived');
  await waitUntil(() => keep.readOfflinePlaces('maple-nora').length === 0, 'the old 10:00 is not kept any longer');
});

test('Watched offline counts on phone at once: tick, bar, and Play opens first unwatched kept episode (immediately and after reopen)', async () => {
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog', parts: [] });
  const ep2 = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', parts: [] });
  const ep3 = makeKeptEpisode({ s: 1, e: 3, episodeName: 'Bell Buoy', parts: [] });
  const now = realNow();
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: now });

  // Part A: Reopen offline with S1 E1 watched (95%) and S1 E2 halfway (50%) in couch-keep-places.
  const storedPlaces = JSON.stringify({
    'maple-nora': [
      { id: 'series-2002', season: 1, episode: 2, position_ms: 1440_000, duration_ms: 2880_000, at_ms: now - 10_000 },
      { id: 'series-2002', season: 1, episode: 1, position_ms: 2736_000, duration_ms: 2880_000, at_ms: now - 60_000 },
    ],
  });
  const b1 = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session, 'couch-keep-places': storedPlaces },
    app: createPretendApp({ online: false, keptList: [ep1, ep2, ep3] }),
  });
  await waitUntil(() => all(b1.page, '.episode').length === 3, 'offline episodes rendered');
  const epsA = all(b1.page, '.episode');
  assert.equal(epsA[0].dataset.watched, '1', 'S1 E1 shows watched tick');
  assert.ok(!epsA[0].querySelector('.bar'), 'S1 E1 watched episode has no progress bar');
  assert.equal(epsA[1].dataset.watched, undefined, 'S1 E2 not watched yet');
  assert.ok(epsA[1].querySelector('.bar'), 'S1 E2 shows progress bar');
  one(b1.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => b1.app.loads().length === 1, 'Play resumes S1 E2');
  assert.equal(b1.app.loads()[0].kept, 'series-2002:1:2');

  // Part B: Reopen offline with ONLY S1 E1 watched (95%) and S1 E2 not started -> Play opens S1 E2 (first unwatched)!
  const onlyEp1Watched = JSON.stringify({
    'maple-nora': [
      { id: 'series-2002', season: 1, episode: 1, position_ms: 2736_000, duration_ms: 2880_000, at_ms: now - 60_000 },
    ],
  });
  const b2 = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session, 'couch-keep-places': onlyEp1Watched },
    app: createPretendApp({ online: false, keptList: [ep1, ep2, ep3] }),
  });
  await waitUntil(() => all(b2.page, '.episode').length === 3, 'offline episodes rendered (Part B)');
  assert.equal(all(b2.page, '.episode')[0].dataset.watched, '1', 'S1 E1 marked watched');
  one(b2.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => b2.app.loads().length === 1, 'Play opens first unwatched kept episode (S1 E2)');
  assert.equal(b2.app.loads()[0].kept, 'series-2002:1:2');

  // Part C: Watch S1 E1 live offline to 92% (between 90% and 98%) and press Back -> tick & Play opens S1 E2 right away!
  const b3 = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session },
    app: createPretendApp({ online: false, keptList: [ep1, ep2, ep3] }),
  });
  await waitUntil(() => all(b3.page, '.episode').length === 3, 'offline episodes rendered (Part C)');
  one(b3.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => b3.app.loads().length === 1, 'S1 E1 started');
  b3.app.emit('time', { currentTime: 0, duration: 2880 });
  b3.app.emit('state', { state: 'playing' });
  b3.app.emit('time', { currentTime: 2650, duration: 2880 }); // 92%
  b3.page.press('Escape');
  await waitUntil(() => all(b3.page, '.episode').length === 3, 'returned to series page');
  assert.equal(all(b3.page, '.episode')[0].dataset.watched, '1', 'S1 E1 ticked immediately at 92%');
  one(b3.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => b3.app.loads().length === 2, 'Play immediately opens S1 E2');
  assert.equal(b3.app.loads()[1].kept, 'series-2002:1:2');
});

test('Two people on one phone: unreachable Couch with online() === true picks couch-session person, not lastProfileId()', async () => {
  svc.state.awayNetworkDrop = true;
  const aliceMovie = makeKeptMovie({ id: 'movie-2001', profile: 'maple-nora', added_ms: realNow() - 120_000 });
  const bobMovie = makeKeptMovie({ id: 'movie-2004', name: 'Salt and Cedar', profile: 'maple-milo', added_ms: realNow() - 5_000 });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
  const { page } = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: { 'couch-session': session },
    app: createPretendApp({ online: true, keptList: [aliceMovie, bobMovie] }),
  });
  await waitUntil(() => Boolean(one(page, '.keep-offline')), 'offline page shown');
  assert.equal(store.profileId, 'maple-nora', 'uses Alice from couch-session, not Bob who kept more recently');
  const cards = one(page, '.keep-row').querySelectorAll('.card');
  assert.deepEqual(cards.map((c) => c.dataset.id), ['movie-2001'], 'shows only Alice list');
});

test('Tapping "Stoppen" after a download finishes while the menu is open calls keepRemove, not keepStop', async () => {
  const coming = makeKeptMovie({ id: 'movie-2001', state: 'coming', got: 1_190_000_000 });
  const { page, app } = await boot('/title/movie-2001', {
    view: 'phone',
    lang: 'nl',
    app: createPretendApp({ keptList: [coming] }),
  });
  await waitUntil(() => Boolean(one(page, '.btn-keep')), 'movie keep button rendered');
  one(page, '.btn-keep').click();
  await waitUntil(() => Boolean(one(page, '.ask')), 'Stoppen menu open');

  // Download completes while "Stoppen" menu is still open!
  app.emitKept({ ...coming, state: 'done', got: coming.bytes });
  await flush();
  one(page, '.ask-buttons').querySelector('button').click();
  assert.deepEqual(app.removeCalls(), ['movie-2001'], 'calls keepRemove for finished file');
  assert.deepEqual(app.stopCalls(), [], 'does not call keepStop on finished file');
});

test('Returning online from an offline placeholder profile redraws Home with the real name and avatar', async () => {
  const soloMovie = makeKeptMovie({ id: 'movie-2001', profile: 'solo-bram' });
  const session = JSON.stringify({ profileId: 'solo-bram', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() });
  const app = createPretendApp({ online: false, keptList: [soloMovie] });
  const { page } = await boot('', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-device': deviceToken('solo'), 'couch-session': session },
    app,
  });
  await waitUntil(() => Boolean(one(page, '.keep-offline')), 'started offline with placeholder profile');
  assert.equal(store.me.profile.name, '', 'placeholder profile starts with blank name');

  app.setOnline(true);
  await waitUntil(() => one(page, '.tab-me')?.textContent === 'Bram', 'Me tab redraws with real profile name Bram');
  assert.equal(store.me.profile.animal, 'owl', 'real profile animal loaded');
});

test('Browsing series pages prunes detached keep buttons while keeping all sibling episode buttons mounted', async () => {
  const { page, app } = await boot('/title/series-2002', { view: 'phone', lang: 'nl' });
  await waitUntil(() => all(page, '.keep-btn').length === 3, 'Season 1 buttons mounted');
  await flush();
  assert.equal(keep.mountedCount(), 3, 'all 3 sibling buttons mounted');

  // Verify every sibling button (not just the last) updates on progress ticks!
  const ep1Btn = all(page, '.keep-btn').find((b) => b.dataset.key === 'series-2002:1:1');
  app.emitKept(makeKeptEpisode({ s: 1, e: 1, state: 'coming', bytes: 1000, got: 500 }));
  assert.equal(ep1Btn.dataset.keep, 'coming', 'first sibling episode button receives updates');

  // Switch to Season 2 (2 episodes) -> Season 1 buttons pruned!
  const pick = one(page, '.season-pick');
  pick.value = '2';
  pick.fire('change');
  await waitUntil(() => all(page, '.keep-btn').length === 2, 'Season 2 rendered');
  await flush();
  assert.equal(keep.mountedCount(), 2, 'detached Season 1 buttons pruned on season switch');

  // Navigate to Home -> all detached title buttons pruned!
  one(page, '.phone-top').querySelector('button').click();
  await waitUntil(() => Boolean(one(page, '.phone-home')), 'back on Home');
  await flush();
  assert.equal(keep.mountedCount(), 0, 'no detached keep buttons leaked after leaving title page');
});

test('R17a. Offline kept film starts at the place from another device named on its page', async () => {
  const now = realNow();
  const cachedProfiles = JSON.stringify({
    household: 'maple',
    profiles: [{ id: 'maple-nora', name: 'Nora', animal: 'fox', settings: { language: 'nl' } }],
  });
  const cachedHome = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2003'] }],
    titles: {
      'movie-2003': {
        kind: 'movie',
        name: 'Northbound Signal',
        year: '2023',
        genres: ['thriller'],
        length: [{ key: 'time_left', minutes: 10 }],
        place: { at: 0.85, minutes_left: 10 },
      },
    },
  });
  const kept = makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' });
  kept.info.runtime = null;
  kept.info.length = [{ key: 'time_left', minutes: 10 }];
  kept.info.expectedSeconds = 4000;
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: now });

  const { page, app } = await boot('/title/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: {
      'couch-session': session,
      'couch-cache:maple:profiles': cachedProfiles,
      'couch-cache:maple:home:maple-nora': cachedHome,
    },
    app: createPretendApp({ online: false, keptList: [kept] }),
  });

  await waitUntil(() => Boolean(one(page, '.phone-title')), 'offline film title page');
  assert.match(one(page, '.length').textContent, /nog 10 min/);
  const playBtn = one(page, '.title-text').querySelector('.btn-main');
  assert.equal(playBtn.textContent, 'Verder kijken');
  playBtn.click();

  await waitUntil(() => app.loads().length === 1, 'kept film starts offline');
  assert.equal(app.loads()[0].kept, 'movie-2003');
  assert.equal(app.loads()[0].startTime, 3400);

  // Under 5 s or from 90 % on starts from 0:00; when runtime and expectedSeconds are absent, length_ms is used.
  const cached90 = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2003'] }],
    titles: {
      'movie-2003': {
        kind: 'movie', name: 'Northbound Signal', year: '2023', genres: ['thriller'],
        length: [{ key: 'time_left', minutes: 10 }],
        place: { at: 0.9, minutes_left: 10 },
      },
    },
  });
  const keptByFileLen = makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' });
  keptByFileLen.info.runtime = null;
  keptByFileLen.info.expectedSeconds = 0;
  keptByFileLen.length_ms = 6_000_000;
  const b90 = await boot('/play/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session, 'couch-cache:maple:profiles': cachedProfiles, 'couch-cache:maple:home:maple-nora': cached90 },
    app: createPretendApp({ online: false, keptList: [keptByFileLen] }),
  });
  await waitUntil(() => b90.app.loads().length === 1, '90% film starts offline');
  assert.equal(b90.app.loads()[0].startTime, 0, 'from 90% on starts from the beginning');

  const cachedTiny = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2003'] }],
    titles: {
      'movie-2003': {
        kind: 'movie', name: 'Northbound Signal', year: '2023', genres: ['thriller'],
        length: [],
        place: { at: 0.0005 },
      },
    },
  });
  const bTiny = await boot('/play/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session, 'couch-cache:maple:profiles': cachedProfiles, 'couch-cache:maple:home:maple-nora': cachedTiny },
    app: createPretendApp({ online: false, keptList: [keptByFileLen] }),
  });
  await waitUntil(() => bTiny.app.loads().length === 1, 'under-5s film starts offline');
  assert.equal(bTiny.app.loads()[0].startTime, 0, 'under 5 s starts from the beginning');

  // Length only in kept file's length_ms (no runtime, no expectedSeconds) -> uses length_ms, never a 45-min guess.
  const cachedHalf = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2003'] }],
    titles: {
      'movie-2003': {
        kind: 'movie', name: 'Northbound Signal', year: '2023', genres: ['thriller'],
        length: [],
        place: { at: 0.5 },
      },
    },
  });
  const bLen = await boot('/play/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session, 'couch-cache:maple:profiles': cachedProfiles, 'couch-cache:maple:home:maple-nora': cachedHalf },
    app: createPretendApp({ online: false, keptList: [keptByFileLen] }),
  });
  await waitUntil(() => bLen.app.loads().length === 1, 'film with length_ms only starts offline');
  assert.equal(bLen.app.loads()[0].startTime, 3000, 'uses kept file length_ms (6000s * 0.5)');

  // Length completely unknown -> never guesses 45 min; waits for real file duration.
  const keptNoLen = makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' });
  keptNoLen.info.runtime = null;
  keptNoLen.info.expectedSeconds = 0;
  keptNoLen.length_ms = 0;
  const bNoLen = await boot('/play/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    stored: { 'couch-session': session, 'couch-cache:maple:profiles': cachedProfiles, 'couch-cache:maple:home:maple-nora': cachedHalf },
    app: createPretendApp({ online: false, keptList: [keptNoLen] }),
  });
  await waitUntil(() => bNoLen.app.loads().length === 1, 'film without known length starts offline');
  assert.equal(bNoLen.app.loads()[0].startTime, 0, 'never guesses 45 min when length is unknown');
  assert.equal(bNoLen.app.loads()[0].startPart, 0.5, 'carries the fraction until real duration arrives');
  bNoLen.app.emit('time', { currentTime: 0, duration: 5000 });
  assert.deepEqual(bNoLen.app.seeks(), [2500], 'seeks to exact fraction once file duration is known');
});

test('R17b. Offline kept episode starts at the place from another device, and another episode does not use it', async () => {
  const now = realNow();
  const cachedProfiles = JSON.stringify({
    household: 'maple',
    profiles: [{ id: 'maple-nora', name: 'Nora', animal: 'fox', settings: { language: 'nl' } }],
  });
  const cachedHome = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] }],
    titles: {
      'series-2002': {
        kind: 'series',
        name: 'Harbour of Glass',
        year: '2022',
        genres: ['drama'],
        length: [{ key: 'per_episode', minutes: 48 }],
        place: { season: 1, episode: 2, episode_name: 'Low Tide', at: 0.35, minutes_left: 31 },
      },
    },
  });
  const ep1 = makeKeptEpisode({ s: 1, e: 1, episodeName: 'First Fog', parts: [] });
  const ep2 = makeKeptEpisode({ s: 1, e: 2, episodeName: 'Low Tide', parts: [] });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: now });
  const stored = {
    'couch-session': session,
    'couch-cache:maple:profiles': cachedProfiles,
    'couch-cache:maple:home:maple-nora': cachedHome,
  };

  // Playing S1 E2 (the episode with progress from another device) starts at 0.35 * 2880 = 1008s.
  const bEp2 = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored,
    app: createPretendApp({ online: false, keptList: [ep1, ep2] }),
  });
  await waitUntil(() => all(bEp2.page, '.episode').length === 2, 'offline series page');
  const mainPlay = one(bEp2.page, '.title-text').querySelector('.btn-main');
  assert.match(mainPlay.textContent, /Verder met S1 A2/);
  mainPlay.click();
  await waitUntil(() => bEp2.app.loads().length === 1, 'S1 E2 loaded offline');
  assert.equal(bEp2.app.loads()[0].kept, 'series-2002:1:2');
  assert.equal(Math.round(bEp2.app.loads()[0].startTime), 1008);

  // Playing S1 E1 (another episode) NEVER uses S1 E2's progress: starts at 0:00.
  const bEp1 = await boot('/title/series-2002', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored,
    app: createPretendApp({ online: false, keptList: [ep1, ep2] }),
  });
  await waitUntil(() => all(bEp1.page, '.episode').length === 2, 'offline series page for S1 E1');
  all(bEp1.page, '.episode')[0].click();
  await waitUntil(() => bEp1.app.loads().length === 1, 'S1 E1 loaded offline');
  assert.equal(bEp1.app.loads()[0].kept, 'series-2002:1:1');
  assert.equal(bEp1.app.loads()[0].startTime, 0, 'another episode place is not used');
});

test('R17d. What was watched without internet stays on the page until the service has heard it', async () => {
  const auth = { authorization: `Bearer ${svc.issueToken('maple')}` };
  const detail = await (await realFetch(`${svc.origin}/api/title/movie-2003?profile=maple-nora`, { headers: auth })).text();
  await realFetch(`${svc.origin}/api/continue/movie-2003?profile=maple-nora`, { method: 'DELETE', headers: auth });
  svc.state.placesPlan = () => ({ status: 503 });
  const { page } = await boot('/title/movie-2003', {
    view: 'phone',
    stored: {
      'couch-cache:maple:title:maple-nora:movie-2003': detail,
      'couch-keep-places': JSON.stringify({ 'maple-nora': [{ id: 'movie-2003', position_ms: 4_092_000, duration_ms: 6_600_000, at_ms: realNow() - 3 * 60 * 60 * 1000 }] }),
    },
    app: createPretendApp({ online: true, keptList: [makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' })] }),
  });
  await waitUntil(() => svc.state.requests.filter((r) => r.path === '/api/title/movie-2003').length > 1, 'the page asked again');
  await waitMs(80);
  assert.equal(one(page, '.btn-main').textContent, 'Resume', 'the service does not know this place yet');

  // Heard and answered: from then on the service is right again.
  svc.state.placesPlan = null;
  await keep.flushOfflinePlaces();
  assert.equal(keep.hasUnsentPlace('maple-nora', 'movie-2003'), false);
});

test('R17e. Offline: of Home and the page of the film, the one this phone read last says where it is', async () => {
  const now = realNow();
  const hour = 60 * 60 * 1000;
  const summary = (place) => ({
    kind: 'movie', name: 'Northbound Signal', year: '2023', genres: ['thriller'],
    length: [place ? { key: 'time_left', minutes: place.minutes_left } : { key: 'duration', minutes: 100 }],
    ...(place ? { place } : {}),
  });
  const home = (place, keptAt) => JSON.stringify({
    kept_at: keptAt,
    rows: place ? [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2003'] }] : [],
    titles: { 'movie-2003': summary(place) },
  });
  const film = (place, keptAt) => JSON.stringify({ kept_at: keptAt, id: 'movie-2003', title: summary(place), is_watched: !place, similar: [] });
  const half = { at: 0.5, minutes_left: 50 };
  const far = { at: 0.8, minutes_left: 20 };
  const starts = async (homeRaw, filmRaw) => {
    const kept = makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' });
    kept.info.runtime = 100;
    const { page, app } = await boot('/title/movie-2003', {
      view: 'phone',
      omitProfileParam: true,
      stored: {
        'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: now }),
        'couch-cache:maple:profiles': JSON.stringify({ household: 'maple', profiles: [{ id: 'maple-nora', name: 'Nora', animal: 'fox', settings: { language: 'en' } }] }),
        'couch-cache:maple:home:maple-nora': homeRaw,
        'couch-cache:maple:title:maple-nora:movie-2003': filmRaw,
      },
      app: createPretendApp({ online: false, keptList: [kept] }),
    });
    await waitUntil(() => Boolean(one(page, '.phone-title')), 'the page of the film without internet');
    const picture = one(page, '.stage-art')?.getAttribute('src') ?? '';
    one(page, '.title-text').querySelector('.btn-main').click();
    await waitUntil(() => app.loads().length === 1, 'the kept film');
    return { at: app.loads()[0].startTime, picture };
  };
  const newerPage = await starts(home(half, now - 5 * hour), film(far, now - hour));
  assert.equal(newerPage.at, 4800, 'its page was read later than Home');
  assert.ok(!newerPage.picture.includes(IMAGES_PREFIX), `the picture is the one on the phone: ${newerPage.picture}`);
  assert.equal((await starts(home(half, now - 5 * hour), film(null, now - hour))).at, 0, 'finished elsewhere, as its page said last');
  assert.equal((await starts(home(far, now - hour), film(half, now - 5 * hour))).at, 4800, 'Home was read later than its page');
});

test('R17f. A film that was half watched when it was kept: its page says how long it is now, not what was left that day', async () => {
  const kept = makeKeptMovie({ id: 'movie-2003', name: 'Northbound Signal' });
  Object.assign(kept, { length_ms: 6_000_000 });
  Object.assign(kept.info, { runtime: null, expectedSeconds: 0, length: [{ key: 'time_left', minutes: 10 }] });
  const { page, app } = await boot('/title/movie-2003', {
    view: 'phone',
    omitProfileParam: true,
    stored: {
      'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: realNow() }),
      'couch-cache:maple:profiles': JSON.stringify({ household: 'maple', profiles: [{ id: 'maple-nora', name: 'Nora', animal: 'fox', settings: { language: 'en' } }] }),
    },
    app: createPretendApp({ online: false, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(page, '.phone-title')), 'the page of the film without internet');
  assert.match(one(page, '.length').textContent, /1h 40m/);
  assert.doesNotMatch(one(page, '.length').textContent, /left/);
  assert.equal(one(page, '.btn-main').textContent, 'Play');

  one(page, '.btn-main').click();
  await waitUntil(() => app.loads().length === 1, 'the kept film');
  app.emit('time', { currentTime: 10, duration: 6000 });
  app.emit('state', { state: 'playing' });
  app.emit('time', { currentTime: 1500, duration: 6000 });
  app.emit('time', { currentTime: 3000, duration: 6000 });
  page.press('Escape');
  await waitUntil(() => one(page, '.btn-main')?.textContent === 'Resume', 'back on its page');
  assert.match(one(page, '.length').textContent, /50 min left/);
});

test('R17c. Offline kept film: a newer place made on this phone wins, and no place starts at 0:00', async () => {
  const now = realNow();
  const cachedProfiles = JSON.stringify({
    household: 'maple',
    profiles: [{ id: 'maple-nora', name: 'Nora', animal: 'fox', settings: { language: 'nl' } }],
  });
  const cachedHome = JSON.stringify({
    rows: [{ id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2001'] }],
    titles: {
      'movie-2001': {
        kind: 'movie',
        name: 'The Lantern Maker',
        year: '2021',
        genres: ['adventure'],
        length: [{ key: 'time_left', minutes: 100 }],
        place: { at: 0.3, minutes_left: 100 },
      },
    },
  });
  const session = JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: null, at: now });
  const kept = makeKeptMovie({ id: 'movie-2001' });

  // Newer place made on this phone offline (5400s of 8520s) beats the older 0.3 place from another device.
  const phonePlace = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', position_ms: 5_400_000, duration_ms: 8_520_000, at_ms: now - 30_000 }],
  });
  const bPhone = await boot('/title/movie-2001', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: {
      'couch-session': session,
      'couch-cache:maple:profiles': cachedProfiles,
      'couch-cache:maple:home:maple-nora': cachedHome,
      'couch-keep-places': phonePlace,
    },
    app: createPretendApp({ online: false, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(bPhone.page, '.phone-title')), 'offline title with phone place');
  assert.equal(one(bPhone.page, '.title-text').querySelector('.btn-main').textContent, 'Verder kijken');
  one(bPhone.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => bPhone.app.loads().length === 1, 'starts at phone place');
  assert.equal(bPhone.app.loads()[0].startTime, 5400, 'newer place made on this phone wins');

  // No progress at all (even with a stale >10m couch-places entry) -> starts at 0:00.
  const staleLocal = JSON.stringify({
    'maple-nora': [{ id: 'movie-2001', at: 600, total: 8520, t: now - 3 * 24 * 60 * 60 * 1000 }],
  });
  const bNone = await boot('/title/movie-2001', {
    view: 'phone',
    omitProfileParam: true,
    lang: 'nl',
    stored: {
      'couch-session': session,
      'couch-cache:maple:profiles': cachedProfiles,
      'couch-places': staleLocal,
    },
    app: createPretendApp({ online: false, keptList: [kept] }),
  });
  await waitUntil(() => Boolean(one(bNone.page, '.phone-title')), 'offline title with no progress');
  assert.equal(one(bNone.page, '.title-text').querySelector('.btn-main').textContent, 'Afspelen');
  one(bNone.page, '.title-text').querySelector('.btn-main').click();
  await waitUntil(() => bNone.app.loads().length === 1, 'starts at beginning');
  assert.equal(bNone.app.loads()[0].startTime, 0, 'from the start when there is no place');
});
