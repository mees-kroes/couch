// Playing, also in Chromium 56 / Tizen 4 and with window.COUCH_BASE
// and Part B real playback, abilities, fallback, reporting, WebVTT/subtitles, early search,
// optimistic Save/Unwatch with rollback, and native shell transparency against fake-service.mjs and a fake CouchPlayer.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { applyPlayerTracks, confirmTiming, createPlaySession, renewSubtitles, subtitlesIn, updatePlaySession } from '../site/js/files.js';
import { store } from '../site/js/store.js';
import { cleanCueText, cueAt, parseVtt } from '../site/js/vtt.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

// Every page here lives in one process, so an answer that comes late is kept in the storage of the page opened after it.
// This counts what is still on its way about what the service can do, until the page that asked has kept it.
const realFetch = globalThis.fetch;
let healthOnItsWay = 0;
globalThis.fetch = async (input, init) => {
  if (!String(input).includes('/api/health')) return realFetch(input, init);
  healthOnItsWay += 1;
  try {
    const answer = await realFetch(input, init);
    const data = await answer.json();
    answer.json = async () => data;
    return answer;
  } finally {
    setImmediate(() => { healthOnItsWay -= 1; });
  }
};

const waitMs = (ms = 25) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

// Reusable fake CouchPlayer matching the CouchPlayer interface.
function createFakeCouchPlayer({ platform = 'tizen', abilities = undefined, autoPlay = false } = {}) {
  const listeners = new Map();
  const calls = [];
  let abilitiesCalls = 0;
  let state = { state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] };

  const emit = (event, payload = {}) => {
    if (event === 'state' && payload.state) {
      state.state = payload.state;
      state.paused = payload.state !== 'playing' && payload.state !== 'buffering';
    } else if (event === 'time') {
      if (typeof payload.currentTime === 'number') state.currentTime = payload.currentTime;
      if (typeof payload.duration === 'number') state.duration = payload.duration;
    } else if (event === 'tracks') {
      if (Array.isArray(payload.audio)) state.audioTracks = payload.audio;
      if (Array.isArray(payload.subtitles)) state.subtitleTracks = payload.subtitles;
    }
    for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
  };

  const player = {
    platform,
    calls,
    emit,
    get abilitiesCount() { return abilitiesCalls; },
    load(src) {
      calls.push({ method: 'load', source: src });
      state.state = 'loading';
      state.currentTime = src.startTime || 0;
      emit('state', { state: 'loading' });
      if (autoPlay) {
        if (src.url.includes('/broken/')) {
          realTimeout(() => emit('error', { code: 'DECODE', message: 'broken' }), 10);
        } else if (!src.url.includes('/never-starts/')) {
          realTimeout(() => {
            emit('state', { state: 'ready' });
            emit('state', { state: 'playing' });
            emit('time', { currentTime: src.startTime || 0, duration: 3000 });
          }, 10);
        }
      }
    },
    play() { calls.push({ method: 'play' }); emit('state', { state: 'playing' }); },
    pause() { calls.push({ method: 'pause' }); emit('state', { state: 'paused' }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; emit('time', { currentTime: seconds, duration: state.duration || 3000 }); },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; state.paused = true; },
    setAudioTrack(id) { calls.push({ method: 'setAudioTrack', id }); },
    setSubtitleTrack(id) { calls.push({ method: 'setSubtitleTrack', id }); },
    setExternalSubtitle(url) { calls.push({ method: 'setExternalSubtitle', url }); },
    setVolume(level) { calls.push({ method: 'setVolume', level }); },
    setMuted(muted) { calls.push({ method: 'setMuted', muted }); },
    getState() { return { ...state }; },
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() { calls.push({ method: 'exit' }); },
    openServerSettings() { calls.push({ method: 'openServerSettings' }); },
  };
  if (abilities !== undefined) {
    player.abilities = () => {
      abilitiesCalls += 1;
      return abilities;
    };
  }
  return player;
}

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.tooManyDevices = false;
  svc.state.wrongTries = 0;
  svc.state.notReadyProfiles.clear();
  svc.state.isOld = false;
  svc.state.similarPending.clear();
  svc.state.homeBuilder = null;
  svc.state.pickBuilder = null;
  svc.state.requests.length = 0;
  svc.state.lastSettingsPut = null;
  svc.state.resetMutable();
  const nora = svc.profilesByHousehold.maple.find((p) => p.id === 'maple-nora');
  nora.settings = {
    language: 'en',
    trailers: true,
    ask_after: 3,
    audio: ['original'],
    subtitles: ['en', 'nl'],
    subtitles_on: true,
    subtitle_size: 'medium',
    face: { animal: 'fox', colour: 'amber' },
  };
});

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

const titleCards = (page) => page.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset);

async function openApp(path = '/?view=tv', { storedEntries = [], userAgent = '', couchBase = undefined, couchPlayer = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchBase, couchPlayer });
  if (userAgent) {
    Object.defineProperty(globalThis, 'navigator', { value: { userAgent, language: 'en-US', languages: ['en-US'] }, configurable: true });
  }
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?play=${run++}`);
  return page;
}

// Part A tests ---------------------------------------------------------------

test('loading card borderless state, Chromium 56 CSS/mask rules, phone About alignment, episode length nowrap', () => {
  const base = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  const picture = readFileSync(new URL('../site/css/picture.css', import.meta.url), 'utf8');
  const desktop = readFileSync(new URL('../site/css/desktop.css', import.meta.url), 'utf8');
  const phone = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');

  // Loading cards start at opacity 0 on flat dark surface and reveal on .is-loaded
  assert.match(base, /\.face \.art \{[^}]*opacity: 0;/);
  assert.match(base, /\.face \.art\.is-loaded \{ opacity: 1; \}/);
  assert.match(base, /img \{[^}]*border: 0;/);

  // No narrow .is-tall cards anywhere; upright posters crop top and darken bottom
  assert.doesNotMatch(base, /\.is-tall \.face \{ aspect-ratio: 2 \/ 3;/);
  assert.match(base, /\.face\.is-poster \.art \{ object-position: 50% 25%; \}/);

  // Episode length never breaks across two lines; phone About aligns with rest of page (-8px matches 8px btn-text padding)
  assert.match(desktop, /\.desk \.episode-head span \{[^}]*white-space: nowrap;[^}]*flex: none;/);
  assert.match(phone, /\.phone \.episode-time \{[^}]*white-space: nowrap;/);
  assert.match(phone, /\.phone \.me-low \{[^}]*margin: 16px 0 0 -8px;/);

  // Picture.css mask only with @supports (mask-composite: intersect), z-index 0/1, pointer-events: none
  assert.ok(!picture.includes('-webkit-mask-composite: source-in)'), 'must not match @supports (-webkit-mask-composite: source-in)');
  assert.match(picture, /@supports \(mask-composite: intersect\)/);
  assert.match(picture, /\.picture \{[^}]*z-index: 0;/);
  assert.match(picture, /\.picture::after \{[^}]*z-index: 1;[^}]*pointer-events: none;/);
});

test('Samsung Back key (10009), CouchPlayer.exit() at first page, Tizen 4 no YouTube trailers, Chromium < 89 click ordering', async () => {
  const fake = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: ['srt'], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv', {
    storedEntries: deviceEntries('maple'),
    userAgent: 'Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36 Chrome/56.0.2924.87 TV Safari/537.36',
    couchPlayer: fake,
  });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);

  // At first page ("Who's watching?"), Samsung Back key (keyCode 10009, Unidentified) calls CouchPlayer.exit()!
  page.down('Unidentified', { keyCode: 10009 });
  assert.equal(fake.calls.filter((c) => c.method === 'exit').length, 1, 'keyCode 10009 exits shell on first page');

  // Enter Nora -> open a title -> Back with XF86Back returns to Home (not exit), then Back returns to Opening, then Back exits!
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 5);
  // Move down to Movies for you -> The Lantern Maker (has trailer in catalog, but on Tizen 4 trailers never start!)
  page.press('ArrowDown', 'Enter');
  await waitUntil(() => page.screen.querySelector('.quiet')?.textContent.includes('Bram Vermeer'));
  assert.equal(page.screen.querySelector('.btn-trailer'), null, 'no trailer button on Tizen 4');
  assert.equal(page.screen.querySelector('iframe'), null, 'no YouTube iframe on Tizen 4');

  // Verify Trailer.start() itself refuses Tizen 4 even if asked directly.
  const { Trailer } = await import('../site/js/trailer.js');
  const slot = document.createElement('div');
  const trl = new Trailer(slot, () => {});
  trl.start('AAAAAAAAAAA', { asked: true });
  assert.equal(slot.children.length, 0, 'Trailer.start() creates no iframe on Tizen 4');

  // XF86Back navigates back layer by layer (Title -> Home row 2 -> Home top row -> Who's watching -> exit).
  page.down('XF86Back', { keyCode: 10009 });
  assert.ok(page.screen.querySelector('.rows'), 'back to Home');
  assert.equal(fake.calls.filter((c) => c.method === 'exit').length, 1);

  page.down('XF86Back', { keyCode: 10009 }); // climbs from Movies for you up to top row (Continue watching)
  page.down('XF86Back', { keyCode: 10009 }); // leaves Home to Who's watching
  assert.ok(page.screen.querySelector('.opening'), 'back to Who is watching');
  assert.equal(fake.calls.filter((c) => c.method === 'exit').length, 1);

  page.down('XF86Back', { keyCode: 10009 });
  assert.equal(fake.calls.filter((c) => c.method === 'exit').length, 2, 'second exit at root');

  // Tv.js wire() does not crash when click handler runs after grid is torn down or dialog is open.
  const { TvView } = await import('../site/js/tv.js');
  const tv = new TvView(document.createElement('div'), { onTrailer() {}, trailersPlay: false, back() {} });
  const btn = document.createElement('button');
  const zone = { id: 'z', els: [btn] };
  tv.zones = [zone];
  tv.wire(zone);
  tv.grid = null;
  assert.doesNotThrow(() => btn.click(), 'wire() safely returns when grid is null');
});

test('window.COUCH_BASE prefixes /api, /img, app pictures, and FontFace font URLs', async () => {
  const registeredFonts = [];
  globalThis.FontFace = class {
    constructor(family, source, desc) {
      this.family = family;
      this.source = source;
      this.desc = desc;
      registeredFonts.push({ family, source, desc });
    }
    async load() { return this; }
  };
  const base = svc.origin;
  const fake = createFakeCouchPlayer({ platform: 'tizen' });
  const page = install({ url: 'file:///opt/usr/apps/couch/index.html?view=desktop', couchBase: base, couchPlayer: fake });
  document.fonts = { add() {}, ready: Promise.resolve() };
  for (const [k, v] of deviceEntries('maple')) page.stored.set(k, v);
  await import(`../site/js/main.js?base=${run++}`);

  try {
    assert.ok(registeredFonts.length >= 2, 'fonts loaded via FontFace with COUCH_BASE');
    assert.ok(registeredFonts.every((f) => f.source.includes(`${base}/assets/fonts/figtree-`)));

    await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
    // API call reached svc.origin even though page URL is file://!
    assert.ok(svc.state.requests.some((r) => r.path === '/api/profiles'));

    page.screen.querySelector('.person').click();
    await waitUntil(() => titleCards(page).length > 5);
    const lantern = titleCards(page).find((c) => c.dataset.id === 'movie-2001');
    assert.equal(lantern.querySelector('img.art').src, `${base}${IMAGES_PREFIX}card/lanternCard.jpg`);

    // Rail avatar reflects chosen animal + colour; profile.avatar & About TMDB logo use COUCH_BASE!
    const railAvatar = page.screen.querySelector('.rail').querySelector('.avatar');
    assert.equal(railAvatar.dataset.animal, 'fox');
    assert.equal(railAvatar.dataset.colour, 'amber');
    assert.equal(store.me.profile.avatar, `${base}/assets/avatars/fox.svg`);
    page.screen.querySelector('.rail-me').click();
    page.screen.querySelectorAll('.btn').find((b) => b.textContent === 'About').click();
    assert.equal(page.screen.querySelector('.about-logo').src, `${base}/assets/tmdb.svg`);
  } finally {
    delete globalThis.FontFace;
  }
});

// Pure WebVTT unit tests -----------------------------------------------

test('WebVTT parser keeps line breaks, drops markup/ASS tags/NOTE, decodes entities, and resolves cues', () => {
  const vtt = [
    '\uFEFFWEBVTT',
    '',
    'NOTE ignore this comment',
    '',
    'STYLE',
    '::cue { color: yellow; }',
    '',
    'cue-1',
    '00:00:01.500 --> 00:00:04.250 align:start line:90%',
    '<i>Hello</i> &amp; <b>world</b>',
    '<v Alice><c.loud>Line 2</c></v><br/>Line 3',
    '',
    '00:05.000 --> 00:08.000',
    '{\\an8}Clean &lt;text&gt; &#39;ok&#39;',
  ].join('\r\n');

  const cues = parseVtt(vtt);
  assert.equal(cues.length, 2);
  assert.equal(cues[0].start, 1.5);
  assert.equal(cues[0].end, 4.25);
  assert.equal(cues[0].text, 'Hello & world\nLine 2\nLine 3');
  assert.equal(cues[1].start, 5);
  assert.equal(cues[1].text, "Clean <text> 'ok'");
  assert.equal(cueAt(cues, 2.0), 'Hello & world\nLine 2\nLine 3');
  assert.equal(cueAt(cues, 4.5), '');
  assert.equal(cueAt(cues, 6.0), "Clean <text> 'ok'");
  assert.equal(parseVtt('<html>not vtt</html>'), null);
  assert.equal(cleanCueText('<i>One</i><br>{\\i1}Two'), 'One\nTwo');
});

// Part B end-to-end tests against fake-service.mjs + fake CouchPlayer --------

test('slow search shows loading screen immediately, stays until playing, Back cancels search, shell enables transparency', async () => {
  svc.state.slowPlayPolls = 3;
  const fake = createFakeCouchPlayer({
    platform: 'tizen',
    abilities: { containers: ['mkv', 'mp4'], video: ['h264', 'hevc'], audio: ['aac', 'ac3'], inside_subtitles: ['srt'], hdr: true, height: 2160 },
  });
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 5);

  // Press Enter on Continue watching (Harbour of Glass S1 E2) -> loading screen appears IMMEDIATELY!
  page.press('Enter');
  assert.ok(page.screen.querySelector('.loading'), 'loading screen shows at once');
  assert.ok(!document.documentElement.classList.contains('has-video'), 'not transparent while loading');

  // Wait for real POST /api/play -> 202 searching, then press Back -> cancels the search!
  await waitUntil(() => svc.state.playStarts.some((s) => !s.body.early));
  page.press('Escape');
  await waitUntil(() => svc.state.cancelledPlays.length >= 1);
  assert.equal(page.screen.querySelector('.loading'), null);
  assert.equal(page.screen.querySelector('.player'), null);
  assert.ok(fake.calls.some((c) => c.method === 'stop'));

  // Now play again and wait through the slow search polls until stream loads!
  svc.state.slowPlayPolls = 2;
  page.press('Enter');
  assert.ok(page.screen.querySelector('.loading'));
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'), 3500);

  // Stream is loaded and even 'ready', but NOT 'playing' yet -> loading screen MUST STILL STAY!
  fake.emit('state', { state: 'ready' });
  assert.ok(page.screen.querySelector('.loading') && !page.screen.querySelector('.loading').classList.contains('is-leaving'), 'loading stays until picture really moves');
  assert.ok(!document.documentElement.classList.contains('has-video'));

  // Now picture really moves ('playing') -> loading leaves AND native shell becomes transparent (has-video)!
  fake.emit('state', { state: 'playing' });
  assert.ok(document.documentElement.classList.contains('has-video'), 'shell sets has-video transparency');
  assert.ok(document.body.classList.contains('has-video'));

  // Verify abilities were sent and only probed once!
  const realStart = svc.state.playStarts.filter((s) => !s.body.early).at(-1);
  assert.deepEqual(realStart.body.can_play, { containers: ['mkv', 'mp4'], video: ['h264', 'hevc'], audio: ['aac', 'ac3'], inside_subtitles: ['srt'], hdr: true, height: 2160 });
  assert.equal(fake.abilitiesCount, 1, 'abilities() asked once and remembered');

  // Leaving playback removes transparency immediately.
  page.press('Escape');
  assert.ok(!document.documentElement.classList.contains('has-video'));
});

test('a TV that takes no more than 32 tracks says so, but only to a service that knows the word', async () => {
  const known = svc.state.can;
  for (const can of [known, [...known, 'tracks']]) {
    // What a page before this one still asks, the service answers with what it could do before.
    await waitUntil(() => healthOnItsWay === 0);
    svc.state.can = can;
    const before = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
    await waitUntil(() => [...before.stored.keys()].some((key) => key.endsWith(':health')));
    svc.state.playStarts.length = 0;
    const abilities = { containers: ['mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: ['srt'], hdr: true, height: 2160, tracks: 32 };
    const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: [...before.stored], couchPlayer: createFakeCouchPlayer({ platform: 'tizen', abilities, autoPlay: true }) });
    // The page before this one still looks ahead for the big title of its home, and that can be the same film: only a real start counts.
    const start = () => svc.state.playStarts.find((s) => s.titleId === 'movie-2001' && !s.body.early);
    await waitUntil(start);
    assert.equal(start().body.can_play.tracks, can.includes('tracks') ? 32 : undefined);
    page.press('Escape');
  }
  svc.state.can = known;
});

test('shell without abilities() sends nothing; browser probes once with inside_subtitles: []; unplayable device gets plain message', async () => {
  // 1. Shell without abilities() sends no can_play field.
  const noAbilitiesShell = createFakeCouchPlayer({ platform: 'tizen', abilities: undefined, autoPlay: true });
  const p1 = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: noAbilitiesShell });
  await waitUntil(() => svc.state.playStarts.some((x) => x.titleId === 'movie-2001' && !x.body.early));
  const shellReq = svc.state.playStarts.find((x) => x.titleId === 'movie-2001' && !x.body.early);
  assert.equal('can_play' in shellReq.body, false, 'shell without abilities() sends nothing');
  p1.press('Escape');

  // 2. Real browser CouchBridge.connect() probes canPlayType & MediaSource.isTypeSupported ONCE and remembers it, always sending inside_subtitles: [].
  let canPlayCalls = 0;
  let mseCalls = 0;
  const realPage = install({ url: `${svc.origin}/?view=desktop&profile=maple-nora#/play/movie-2001`, couchPlayer: undefined });
  for (const [k, v] of deviceEntries('maple')) realPage.stored.set(k, v);
  const origDocCreate = globalThis.document.createElement.bind(globalThis.document);
  globalThis.document.createElement = (tag) => {
    const node = origDocCreate(tag);
    if (tag === 'video') {
      node.canPlayType = (mime) => {
        canPlayCalls += 1;
        return mime.includes('mp4') || mime.includes('avc1') || mime.includes('mp4a') ? 'probably' : '';
      };
    }
    return node;
  };
  const prevMse = globalThis.MediaSource;
  globalThis.MediaSource = {
    isTypeSupported: (mime) => {
      mseCalls += 1;
      return mime.includes('vp9') || mime.includes('opus');
    },
  };
  const { resetBridge, deviceAbilities } = await import('../site/js/bridge.js');
  resetBridge();
  const a1 = deviceAbilities();
  const callsAfterFirst = canPlayCalls + mseCalls;
  const a2 = deviceAbilities();
  assert.ok(canPlayCalls > 0 && mseCalls > 0, 'browser probes both canPlayType and MediaSource.isTypeSupported');
  assert.equal(canPlayCalls + mseCalls, callsAfterFirst, 'abilities probe runs once and is remembered');
  assert.deepEqual(a1, a2);
  assert.deepEqual(a1.inside_subtitles, [], 'browser never reports inside_subtitles');
  assert.ok(a1.containers.includes('mp4') && a1.video.includes('h264') && a1.video.includes('vp9') && a1.audio.includes('aac') && a1.audio.includes('opus'));
  globalThis.MediaSource = prevMse;
  globalThis.document.createElement = origDocCreate;

  // 3. Browser sends inside_subtitles: []; unplayable device gets plain message.
  svc.state.playStarts.length = 0;
  const cantPlayBrowser = createFakeCouchPlayer({
    platform: 'web',
    abilities: { containers: [], video: [], audio: [], inside_subtitles: ['srt'], hdr: false, height: 1080 },
  });
  const p2 = await openApp('/?view=desktop&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: cantPlayBrowser });
  await waitUntil(() => p2.screen.querySelector('.loading-wish')?.textContent.includes('plays on the TV'));
  const browserReq = svc.state.playStarts.find((x) => x.titleId === 'movie-2001' && !x.body.early);
  assert.ok(browserReq?.body?.can_play, 'browser sends can_play');
  assert.deepEqual(browserReq.body.can_play.inside_subtitles, [], 'browser always sends empty inside_subtitles');
  assert.equal(p2.screen.querySelector('.loading-wish').textContent, 'This movie plays on the TV, but not here.');
  assert.deepEqual(p2.screen.querySelector('.loading-buttons').querySelectorAll('button').map((b) => b.textContent), ['Back', 'Something is wrong']);
});

test('file that never starts (15s timeout) or breaks off silently takes the next one at same place up to 3 times, then shows plain error', async (t) => {
  svc.state.firstFileMode = 'never_starts';
  const fake = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });

  // Wait for initial load (never-starts file!)
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 1);
  const firstLoad = fake.calls.find((c) => c.method === 'load').source;
  assert.ok(firstLoad.url.includes('/never-starts/'));

  // Enable mock timers for the 15s timeout!
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // Trigger a fresh error on attempt 1 -> retries silently at same startTime (retry #1)
  fake.emit('error', { code: 'TIMEOUT', message: 'stalled' });
  t.mock.timers.reset();
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 2);
  const secondLoad = fake.calls.filter((c) => c.method === 'load')[1].source;
  assert.equal(secondLoad.startTime, firstLoad.startTime, 'retry keeps exact same place');
  assert.equal(page.screen.querySelector('.player-error'), null, 'no error message on silent retry');
  assert.ok(page.screen.querySelector('.loading') && !page.screen.querySelector('.loading').classList.contains('is-none'), 'still calmly loading');

  // Now test ALL broken: 3 silent retries, then plain sentence with "Try another one" and "Back"!
  page.press('Escape');
  svc.state.firstFileMode = 'all_broken';
  const fake2 = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page2 = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake2 });

  for (let attempt = 1; attempt <= 4; attempt++) {
    await waitUntil(() => fake2.calls.filter((c) => c.method === 'load').length === attempt);
    fake2.emit('error', { code: 'BROKEN', message: 'failed' });
  }
  await waitUntil(() => page2.screen.textContent.includes('This video isn’t playing.'));
  // Initial load + 3 silent retries = 4 loads total before showing the message!
  assert.equal(fake2.calls.filter((c) => c.method === 'load').length, 4);
  assert.deepEqual(page2.screen.querySelector('.loading-buttons').querySelectorAll('button').map((b) => b.textContent), ['Try another one', 'Back', 'Something is wrong']);
});

test('a file that never emits playing falls back after 15 seconds', async (t) => {
  svc.state.firstFileMode = 'never_starts';
  const fake = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 5);

  // Now enable mock setTimeout right before pressing Play so 15s timer is deterministic!
  t.mock.timers.enable({ apis: ['setTimeout'] });
  page.press('Enter');
  for (let i = 0; i < 80 && fake.calls.filter((c) => c.method === 'load').length < 1; i++) await new Promise((r) => setImmediate(r));
  assert.equal(fake.calls.filter((c) => c.method === 'load').length, 1);

  t.mock.timers.tick(14999);
  assert.equal(fake.calls.filter((c) => c.method === 'load').length, 1, 'does not fail before 15 seconds');
  t.mock.timers.tick(1);
  for (let i = 0; i < 80 && fake.calls.filter((c) => c.method === 'load').length < 2; i++) await new Promise((r) => setImmediate(r));
  assert.equal(fake.calls.filter((c) => c.method === 'load').length, 2, 'falls back to next file at 15 seconds');
  page.press('Escape');
});

test('resumes where person left off, reports start, every 10s progress, pause, and stop on close/TV off', async (t) => {
  const fake = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 5);

  // Harbour of Glass S1 E2 has place.at = 0.35, duration 48m = 2880s -> startTime = 1008s!
  page.press('Enter');
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  const loaded = fake.calls.find((c) => c.method === 'load').source;
  assert.equal(Math.round(loaded.startTime), 1008, 'starts where the person left off');

  // Enable mock timers for 10s progress reporting!
  t.mock.timers.enable({ apis: ['setInterval'] });
  fake.emit('state', { state: 'playing' });
  fake.emit('time', { currentTime: 1008, duration: 2880 });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'));

  fake.emit('time', { currentTime: 1018, duration: 2880 });
  t.mock.timers.tick(10000);
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'progress'));
  assert.equal(svc.state.reports.find((r) => r.event === 'progress').position_ms, 1018000);

  // Pause reports 'pause'
  page.press('Enter');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause'));
  assert.equal(svc.state.reports.find((r) => r.event === 'pause').is_paused, true);

  // Closing the page / TV turning off (visibilitychange -> hidden) reports 'stop'!
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'stop'));
});

test('audio & subtitle merge (no doubles, unknown hidden), 422 silent fallback, VTT rendering, /api/choice, Quality release names & 2 of 14, parts skipping, /api/next', async () => {
  svc.state.includeWrongFirstSub = true; // 'en' has sub-wrong-422 first, then sub-en-good!
  const fake = createFakeCouchPlayer({
    platform: 'tizen',
    abilities: { containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: ['srt'], hdr: true, height: 2160 },
  });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));

  // File starts playing and emits real embedded tracks (including 'und' unknown subtitle & ISO-639-2 'dut'!).
  fake.emit('state', { state: 'playing' });
  fake.emit('tracks', {
    audio: [
      { id: 'av:0', index: 0, language: 'eng', label: 'English', active: true },
      { id: 'av:1', index: 1, language: 'dut', label: 'Dutch', active: false },
    ],
    subtitles: [
      { id: 'av:2', index: 0, language: 'dut', label: 'Dutch', active: false },
      { id: 'av:3', index: 1, language: 'und', label: 'Unknown', active: false },
    ],
  });

  // Nora wants 'en' subtitles first: sub-wrong-422 returns 422 -> silently falls back to sub-en-good!
  await waitUntil(() => {
    fake.emit('time', { currentTime: 5, duration: 2700 });
    return page.screen.querySelector('.player-words').textContent.includes('First line');
  });
  // Line breaks kept, <i>/<b>/<c.yellow>/<br/> dropped, &amp; decoded, NOTE skipped!
  assert.equal(page.screen.querySelector('.player-words').textContent, 'First line & bold\nSecond line\nThird line');

  // Open Languages menu: check no doubles, Dutch embedded + external merged, and NO unknown ('und') language!
  page.screen.querySelector('.player-languages').click();
  const panelText = page.screen.querySelector('.panel').textContent;
  assert.ok(!/und|unknown/i.test(panelText), 'unknown subtitles inside a file show nothing');

  // Switch audio to Dutch -> calls setAudioTrack('av:1') AND persists via PUT /api/choice/series-2002!
  const audioCol = page.screen.querySelectorAll('.panel-column')[0];
  audioCol.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch')).click();
  await waitUntil(() => svc.state.lastChoicePut?.body?.audio === 'nl');
  assert.ok(fake.calls.some((c) => c.method === 'setAudioTrack' && c.id === 'av:1'));

  // Switch subtitles to Dutch -> embedded 'av:2' wins first (inside > matched > other)!
  const subCol = page.screen.querySelectorAll('.panel-column')[1];
  subCol.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch')).click();
  await waitUntil(() => svc.state.lastChoicePut?.body?.subtitle === 'nl');
  assert.ok(fake.calls.some((c) => c.method === 'setSubtitleTrack' && c.id === 'av:2'));

  // Embedded cue event is cleaned and drawn in our own .player-words layer!
  fake.emit('cue', { text: '<i>Hallo</i><br/>wereld', duration: 3 });
  assert.equal(page.screen.querySelector('.player-words').textContent, 'Hallo\nwereld');

  // "Not right?" on Dutch subtitles goes through 3 tracks (1 embedded + 1 matched + 1 other — no doubles!)
  const dutchNote = () => page.screen.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch') && c.getAttribute('aria-pressed') === 'true' && c.closest('.panel-column') === page.screen.querySelectorAll('.panel-column')[1]).querySelector('.choice-note')?.textContent ?? '';
  assert.equal(dutchNote(), '', 'the first one says nothing');
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => dutchNote() === '2 of 3'); // no duplicate embedded tracks
  page.screen.querySelector('.panel-before').click();
  assert.equal(dutchNote(), '', 'the first one again');

  // Close Languages, open Quality menu: rows show only quality names, and Try another one acts at once from the first page!
  page.press('Escape');
  page.screen.querySelector('.player-quality').click();
  const qRows = page.screen.querySelectorAll('.quality');
  assert.deepEqual(qRows.map((r) => r.querySelector('.choice-name').textContent), ['4K', 'Full HD', 'HD']);
  assert.doesNotMatch(page.screen.querySelector('.panel').textContent, /Blu-ray|Netflix|TV|HDR|Direct|Instant/i);

  // Switch to Full HD (14 files) and press "Try another one" directly on the first page -> loads next file and reveals "Previous"!
  qRows[1].click();
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 2);
  fake.emit('state', { state: 'playing' });
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 3);
  fake.emit('state', { state: 'playing' });
  assert.equal(page.screen.querySelector('.panel-before').textContent, 'Previous');
  page.press('Escape');

  // Parts skipping: Harbour of Glass has watched_before: true -> intro (20s..80s) & ads (120s..150s) auto-skip!
  fake.emit('time', { currentTime: 25, duration: 2700 });
  assert.ok(fake.calls.some((c) => c.method === 'seek' && c.seconds === 80), 'intro skipped automatically when watched_before is true');
  fake.emit('time', { currentTime: 125, duration: 2700 });
  assert.ok(fake.calls.some((c) => c.method === 'seek' && c.seconds === 150), 'ads skipped automatically');

  // Next episode card from /api/next (credits start at 2400s -> offers S1 E3 Bell Buoy)!
  fake.emit('time', { currentTime: 2405, duration: 2700 });
  assert.ok(page.screen.querySelector('.next'), 'next episode card appears at credits');
  assert.match(page.screen.querySelector('.next').textContent, /S1 E3  Bell Buoy/);
  page.press('Escape');
});

test('subtitles from outside say in the menu that they are coming, and afterwards only what is not certain', async () => {
  // Nora reads English, and there is nothing inside the film: one that belongs to another film, and one that is good.
  svc.state.includeWrongFirstSub = true;
  svc.state.subtitlePlan.set('sub-en-good', [{ status: 200, afterMs: 150, timing: 'unchecked' }]);
  const fake = createFakeCouchPlayer({ platform: 'web', abilities: { containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  fake.emit('state', { state: 'playing' });
  const words = () => page.screen.querySelectorAll('.panel-column').pop().querySelectorAll('.choice');
  const line = (name) => words().find((c) => c.querySelector('.choice-name').textContent === name);
  const note = (name) => line(name).querySelector('.choice-note')?.textContent ?? '';
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-en-good'));
  page.screen.querySelector('.player-languages').click();
  assert.equal(note('English'), 'Changing', 'it says so while they are on their way');
  assert.equal(note('Dutch'), '', 'nobody knows yet whether another language is in time');
  await waitUntil(() => note('English') === 'Timing may be off'); // and the one that was dropped is not counted

  // Dutch: made for this very file, then one that the service holds against the film and finds right.
  svc.state.subtitlePlan.set('sub-nl-other', [{ status: 200, afterMs: 60, timing: 'right' }]);
  line('Dutch').click();
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-nl-matched') && note('Dutch') === '');
  page.screen.querySelector('.panel-try').click();
  assert.equal(note('Dutch'), 'Changing');
  await waitUntil(() => note('Dutch') === '2 of 2');
  assert.equal(page.screen.querySelector('.panel-try').textContent, 'No other one');
  assert.equal(line('Dutch').getAttribute('aria-pressed'), 'true');
  await waitUntil(() => svc.state.lastChoicePut?.body?.subtitle === 'nl');
  // Back to what her list gives her by itself: that is no choice, so nothing is kept for this show.
  line('English').click();
  await waitUntil(() => svc.state.lastChoicePut && !('subtitle' in svc.state.lastChoicePut.body));
  assert.deepEqual(svc.state.lastChoicePut.body, {});
  assert.equal(line('English').getAttribute('aria-pressed'), 'true');
});

test('a second best language is not kept for the whole show', async () => {
  const nora = svc.profilesByHousehold.maple.find((p) => p.id === 'maple-nora');
  nora.settings = { ...nora.settings, subtitles: ['fr', 'en'] }; // and this film has no French
  const fake = createFakeCouchPlayer({ platform: 'web', abilities: { containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  fake.emit('state', { state: 'playing' });
  page.screen.querySelector('.player-languages').click();
  const line = (name) => page.screen.querySelectorAll('.panel-column').pop().querySelectorAll('.choice').find((c) => c.querySelector('.choice-name').textContent === name);
  assert.equal(line('French').querySelector('.choice-note').textContent, 'Not available');
  line('English').click();
  await waitUntil(() => svc.state.lastChoicePut);
  assert.deepEqual(svc.state.lastChoicePut.body, {}, 'French comes back by itself as soon as there is any');
  line('Off').click();
  await waitUntil(() => svc.state.lastChoicePut.body.subtitles_on === false);
});

test('subtitles stand in the order of the service: inside first, then what fits, and those for signs only at the very end', () => {
  const outside = (id, more = {}) => ({ id, language: 'nl', origin: 'other', how: 'lined', url: `/api/subtitles/${id}`, isForced: false, isSdh: false, sure: false, ...more });
  const inside = (id, track, more = {}) => ({ id, language: 'nl', origin: 'embedded', how: 'inside', index: track + 3, track, isForced: false, isSdh: false, sure: true, ...more });
  const many = Array.from({ length: 12 }, (_, i) => outside(`more-${i}`));
  const session = createPlaySession({
    subtitles: [{ language: 'nl', tracks: [inside('signs', 0, { isForced: true }), inside('for-the-deaf', 1, { isSdh: true }), inside('full', 2), outside('fits', { sure: true }), outside('same-name', { origin: 'matched', how: 'exact' }), ...many] }],
  });
  const order = () => subtitlesIn({ id: 'movie-1' }, null, 'nl', session).map((t) => t.id);
  const expected = ['full', 'for-the-deaf', 'fits', 'same-name', ...many.map((t) => t.id), 'signs'];
  assert.deepEqual(order(), expected);
  // Finding out that one is in time changes nothing about its place, so counting on never jumps.
  confirmTiming(session, 'more-7');
  applyPlayerTracks(session, { audio: [] });
  assert.deepEqual(order(), expected);
  assert.equal(subtitlesIn({ id: 'movie-1' }, null, 'nl', session).find((t) => t.id === 'more-7').sure, true);
  confirmTiming(null, 'more-7');
});

test('what this device cannot show inside a file is not offered again when the player finds it by itself', () => {
  const inside = (id, track, language) => ({ language, tracks: [{ id, language, origin: 'embedded', how: 'inside', index: track + 2, track, isForced: false, isSdh: false, sure: true }] });
  const found = [['2:0', 'en'], ['3:0', 'en'], ['4:0', 'nl'], ['5:0', 'de']].map(([id, language], index) => ({ id, index, language }));
  const data = { subtitles: [inside('english-words', 1, 'en')], hiddenInside: [0, 2] };
  const offered = (from) => ['en', 'nl', 'de'].map((language) => subtitlesIn({ id: 'movie-1' }, null, language, from).map((t) => t.id));
  const session = createPlaySession(data, { countsHidden: true });
  applyPlayerTracks(session, { subtitles: found });
  // The German ones are news to the service, but it did not rule them out either.
  assert.deepEqual(offered(session), [['english-words'], [], ['embedded:5:0']]);
  // The player of a Samsung leaves out what it cannot show, so its first one can be the third in the file.
  const samsung = createPlaySession(data);
  applyPlayerTracks(samsung, { subtitles: [found[2]] });
  assert.deepEqual(offered(samsung), [[], ['embedded:4:0'], []]);
  // Another file of the film has other places.
  updatePlaySession(session, { subtitles: [inside('dutch-words', 2, 'nl')] });
  applyPlayerTracks(session, { subtitles: found });
  assert.deepEqual(offered(session), [['embedded:2:0', 'embedded:3:0'], ['dutch-words'], ['embedded:5:0']]);
  // The same file asked for again after a restart of the service, which has read it this time. Another file says nothing about it.
  const later = createPlaySession({ chosen: 'one' }, { countsHidden: true });
  applyPlayerTracks(later, { subtitles: found });
  renewSubtitles(later, { chosen: 'two', hiddenInside: [0, 1] });
  assert.deepEqual(offered(later)[0], ['embedded:2:0', 'embedded:3:0']);
  renewSubtitles(later, { chosen: 'one', hiddenInside: [0] });
  assert.deepEqual(offered(later)[0], ['embedded:3:0']);
});

test('another version by hand that does not play: the one that did comes back with its own list of what cannot be shown', async () => {
  globalThis.CouchAndroid = { about: () => JSON.stringify({ app_version: '0.4', version_code: 5 }), abilities() {} };
  let first = null;
  svc.state.fileMeta = (id) => {
    first ??= id;
    return { subtitles: [], default_subtitle: null, ...(id === first && { hidden_inside: [0] }) };
  };
  const fake = createFakeCouchPlayer({ platform: 'android', abilities: { containers: ['mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: ['srt', 'ass', 'pgs', 'vobsub'], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  const loads = () => fake.calls.filter((c) => c.method === 'load').map((c) => c.source.url);
  const opens = () => {
    fake.emit('state', { state: 'playing' });
    fake.emit('tracks', { audio: [{ id: '1:0', index: 0, language: 'en' }], subtitles: [{ id: '2:0', index: 0, language: 'en' }] });
  };
  const shown = () => fake.calls.filter((c) => c.method === 'setSubtitleTrack' && c.id !== null).length;
  await waitUntil(() => loads().length === 1);
  opens();
  assert.equal(shown(), 0);
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelectorAll('.quality')[1].click();
  await waitUntil(() => loads().length === 2);
  assert.notEqual(loads()[1], loads()[0]);
  fake.emit('error', { code: 'DECODE', message: 'broken' });
  await waitUntil(() => loads().length === 3);
  assert.equal(loads()[2], loads()[0]);
  opens();
  assert.equal(shown(), 0, 'the pictures inside the first one are left alone');
  delete globalThis.CouchAndroid;
});

test('another version by hand that does not play: the one that did comes back with its own words and sound, and Couch hears which one is on', async () => {
  let first = null;
  const words = (id) => [{ language: 'en', tracks: [{ id, origin: 'matched', url: `/api/subtitles/${id}`, is_forced: false, is_sdh: false, is_synced: true }] }];
  svc.state.extraSubtitles = { 'words-of-one': 'WEBVTT\n\n00:00.000 --> 00:59.000\nThe words of the first\n', 'words-of-two': 'WEBVTT\n\n00:00.000 --> 00:59.000\nThe words of the second\n' };
  svc.state.fileMeta = (id) => {
    first ??= id;
    return id === first
      ? { subtitles: words('words-of-one'), audio: [{ index: 1, track: 0, language: 'en', is_default: true, channels: 6 }], default_audio: 1 }
      : { subtitles: words('words-of-two'), audio: [{ index: 1, track: 0, language: 'fr', is_default: true, channels: 2 }], default_audio: 1 };
  };
  const fake = createFakeCouchPlayer({ platform: 'web', abilities: { containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  const loads = () => fake.calls.filter((c) => c.method === 'load').map((c) => c.source.url);
  const caption = () => page.screen.querySelector('.player-words').textContent;
  const plays = () => { fake.emit('state', { state: 'playing' }); fake.emit('time', { currentTime: 5, duration: 3000 }); };
  await waitUntil(() => loads().length === 1);
  plays();
  await waitUntil(() => caption() === 'The words of the first');
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelectorAll('.quality')[1].click();
  await waitUntil(() => loads().length === 2);
  fake.emit('error', { code: 'DECODE', message: 'broken' });
  await waitUntil(() => loads().length === 3);
  assert.equal(loads()[2], loads()[0]);
  plays();
  await waitUntil(() => caption() !== '');
  assert.equal(caption(), 'The words of the first');
  await waitUntil(() => svc.state.chooses.at(-1)?.file === first);
  page.screen.querySelector('.player-languages').click();
  const sound = page.screen.querySelector('.panel-column').textContent;
  assert.ok(/English/.test(sound) && !/French/.test(sound), sound);
});

test('a film with the pictures of a DVD inside plays on in app 0.7, which says that it shows them and stops the film', async () => {
  const tracks = [{ id: '2:0', index: 0, language: 'en' }, { id: '3:0', index: 1, language: 'nl' }];
  const outside = { id: 'sub-en-good', origin: 'other', url: '/api/subtitles/sub-en-good', is_forced: false, is_sdh: false, is_synced: false };
  const says = ['srt', 'ass', 'pgs', 'vobsub'];
  for (const [code, asks] of [[8, ['srt', 'ass', 'vtt', 'pgs', 'dvbsub']], [9, says]]) {
    svc.state.playStarts.length = 0;
    svc.state.subtitleRequests.length = 0;
    svc.state.fileMeta = () => ({ subtitles: [{ language: 'en', tracks: [outside] }], default_subtitle: outside.id, hidden_inside: [0] });
    globalThis.CouchAndroid = { about: () => JSON.stringify({ app_version: '0.7', version_code: code }), abilities() {} };
    const fake = createFakeCouchPlayer({ platform: 'android', abilities: { containers: ['mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: says, hdr: false, height: 1080 } });
    await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
    await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
    const start = svc.state.playStarts.find((s) => s.titleId === 'movie-2001' && !s.body.early);
    assert.deepEqual(start.body.can_play.inside_subtitles, asks, `app with code ${code}`);
    fake.emit('state', { state: 'playing' });
    fake.emit('tracks', { audio: [{ id: '1:0', index: 0, language: 'en' }], subtitles: tracks });
    // Nora reads English: the words from outside, and never the pictures inside.
    await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-en-good'));
    assert.deepEqual(fake.calls.filter((c) => c.method === 'setSubtitleTrack' && c.id !== null), []);
  }
  delete globalThis.CouchAndroid;
});

test('early searching runs strictly one at a time (Home Continue 1..3, an opened title at once, Next at 2m left) and skips 409 busy', async () => {
  const fake = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);

  // Enter Nora -> Home has 3 Continue watching items (series-2002, movie-2003, movie-2001).
  page.press('Enter');
  await waitUntil(() => svc.state.playStarts.filter((s) => s.body.early).length === 3, 4000);
  const homeEarly = svc.state.playStarts.filter((s) => s.body.early).map((s) => s.titleId);
  assert.deepEqual(homeEarly, ['series-2002', 'movie-2003', 'movie-2001'], 'queued 1st Continue watching, then next 2, in order');

  // 409 search_busy on early search is skipped silently without away bar!
  svc.state.earlyBusy = true;
  svc.state.playStarts.length = 0;
  // Open a title page (movie-2004) -> attempts an early search at once -> gets 409 -> no away bar!
  page.press('ArrowDown', 'ArrowRight', 'Enter'); // Movies for you -> Salt and Cedar (movie-2004)
  await waitUntil(() => page.screen.querySelector('.quiet')?.textContent.includes('Bram Kuiper'));
  await waitUntil(() => svc.state.playStarts.some((s) => s.titleId === 'movie-2004' && s.body.early), 1200);
  assert.equal(page.screen.querySelector('.away-bar'), null, '409 search_busy is skipped silently');

  // While watching, early-searches next episode when <= 2 minutes are left!
  svc.state.earlyBusy = false;
  svc.state.playStarts.length = 0;
  const watchPage = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  fake.emit('state', { state: 'playing' });
  fake.emit('time', { currentTime: 2700, duration: 2880 }); // 180s left -> not yet
  assert.equal(svc.state.playStarts.filter((s) => s.body.early).length, 0);
  fake.emit('time', { currentTime: 2770, duration: 2880 }); // 110s left (<= 120s) -> early search S1 E3!
  await waitUntil(() => svc.state.playStarts.some((s) => s.body.early && s.titleId === 'series-2002' && s.body.episode === 3));
  watchPage.press('Escape');
});

test('an opened title is looked up before what was still being looked up, which gets its turn again after it', async () => {
  const fake = createFakeCouchPlayer({ platform: 'web' });
  const page = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  svc.state.slowPlayPolls = 2;
  page.screen.querySelector('.person').click();
  const early = () => svc.state.playStarts.filter((s) => s.body.early).map((s) => s.titleId);
  await waitUntil(() => early().length === 1, 4000);
  assert.deepEqual(early(), ['series-2002']);
  [...page.screen.querySelectorAll('.card')].find((card) => card.textContent.includes('Salt and Cedar')).click();
  await waitUntil(() => early().length === 2, 1200);
  assert.equal(early()[1], 'movie-2004', 'at once, while the first is still running');
  await waitUntil(() => early().length === 5, 16000);
  assert.deepEqual(early().slice(2), ['series-2002', 'movie-2003', 'movie-2001']);
  svc.state.slowPlayPolls = 0;
});

test('saving and removing from Continue watching update at once and roll back if the service refuses', async () => {
  const fake = createFakeCouchPlayer({ platform: 'web' });
  const page = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  // Open Salt and Cedar (movie-2004, saved initially -> button says "Saved")
  page.screen.querySelector('.person').click();
  await waitUntil(() => titleCards(page).length > 5);
  const moviesRow = page.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'movies');
  moviesRow.querySelectorAll('.card').find((c) => c.dataset.id === 'movie-2004').click();
  await waitUntil(() => page.screen.querySelector('.quiet')?.textContent.includes('Bram Kuiper'));

  const saveBtn = () => page.screen.querySelector('.stage-actions').querySelectorAll('button').find((b) => b.hasAttribute('aria-pressed'));
  assert.equal(saveBtn().textContent, 'Saved');

  // 1. Refuse save -> button changes to "Save" AT ONCE, then rolls back to "Saved" when server returns 500!
  svc.state.refuseSave = true;
  saveBtn().click();
  assert.equal(saveBtn().textContent, 'Save', 'optimistic update changes at once');
  await waitUntil(() => saveBtn().textContent === 'Saved');

  // 2. Allow save -> unsaving persists via DELETE /api/saved/movie-2004!
  svc.state.refuseSave = false;
  saveBtn().click();
  assert.equal(saveBtn().textContent, 'Save');
  await waitUntil(() => svc.state.requests.some((r) => r.method === 'DELETE' && r.path === '/api/saved/movie-2004'));
  assert.equal(saveBtn().textContent, 'Save');

  // 3. Remove from Continue watching on TV Home: refuse -> disappears at once, then comes back on 500!
  const tv = await openApp('/?view=tv', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => tv.screen.querySelectorAll('.person').length === 2);
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelectorAll('.row').some((r) => r.dataset.row === 'continue'));

  const contIds = () => tv.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'continue')?.querySelectorAll('.card').map((c) => c.dataset.id) ?? [];
  assert.deepEqual(contIds(), ['series-2002', 'movie-2003', 'movie-2001']);

  svc.state.refuseUnwatch = true;
  // Open Title page for series-2002 (in Continue watching), click Remove from Continue Watching
  const tvTitle = await openApp('/?view=tv&profile=maple-nora#/title/series-2002', { storedEntries: [...tv.stored.entries()], couchPlayer: fake });
  await waitUntil(() => tvTitle.screen.textContent.includes('Remove from Continue Watching'));
  const removeBtn = () => tvTitle.screen.querySelectorAll('button').find((b) => b.textContent === 'Remove from Continue Watching');
  removeBtn().click();
  // Gone immediately!
  assert.equal(removeBtn(), undefined, 'optimistic unwatch removes button at once');
  // Rolls back when DELETE /api/continue/series-2002 fails!
  await waitUntil(() => Boolean(removeBtn()));

  // 4. Allow unwatch -> stays removed and DELETE /api/continue/series-2002 succeeds!
  svc.state.refuseUnwatch = false;
  removeBtn().click();
  assert.equal(removeBtn(), undefined);
  await waitUntil(() => svc.state.requests.some((r) => r.method === 'DELETE' && r.path === '/api/continue/series-2002'));
  assert.equal(removeBtn(), undefined, 'stays removed after server confirms');
});
