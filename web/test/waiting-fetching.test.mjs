import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { ANIMALS } from '../site/js/face.js';
import { setLevel } from '../site/js/motion.js';
import { ANNOYED_MS, FAINTED_MS, FetchingView, buildWaitingFace } from '../site/js/waiting.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.notReadyProfiles.clear();
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  setLevel(null);
});

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

function createFakeCouchPlayer({ platform = 'tizen', abilities = { containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } } = {}) {
  const handlers = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0, paused: false };
  return {
    platform,
    calls,
    state,
    abilities() { return abilities; },
    load(source) { calls.push({ method: 'load', source }); state.state = 'loading'; state.duration = 0; state.currentTime = source.startTime || 0; },
    play() { calls.push({ method: 'play' }); state.paused = false; },
    pause() { calls.push({ method: 'pause' }); state.paused = true; },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; state.duration = 0; },
    seek(s) { calls.push({ method: 'seek', s }); state.currentTime = s; },
    setAudioTrack() {},
    setSubtitleTrack() {},
    setVolume() {},
    setMuted() {},
    getState() { return { ...state }; },
    on(event, fn) {
      if (!handlers.has(event)) handlers.set(event, new Set());
      handlers.get(event).add(fn);
      return () => handlers.get(event)?.delete(fn);
    },
    emit(event, payload) {
      if (event === 'state' && payload?.state) state.state = payload.state;
      if (event === 'time') {
        if (Number.isFinite(payload?.currentTime)) state.currentTime = payload.currentTime;
        if (Number.isFinite(payload?.duration)) state.duration = payload.duration;
      }
      for (const fn of [...(handlers.get(event) ?? [])]) fn(payload);
    },
  };
}

async function openApp(path, { storedEntries = [], couchPlayer = null } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?wf=${run++}`);
  return page;
}

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

async function drainMicrotasks(rounds = 30) {
  for (let i = 0; i < rounds; i++) await new Promise((r) => setImmediate(r));
}

test('Part 2 fetching screen: polls every 3s, shows real percentage + bar OR elapsed minutes when null (never made-up), jumps when ready, and Back does NOT cancel fetching', async (t) => {
  const now = Date.now();
  svc.state.fetchingPlan = [
    { status: 'fetching', since: now, progress: 0.37 },
    { status: 'fetching', since: now, progress: 0.72 },
    { status: 'ready' },
  ];

  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  for (let i = 0; i < 80 && !page.screen.querySelector('.wait-fetch'); i++) await new Promise((r) => setImmediate(r));

  const loading = page.screen.querySelector('.loading');
  assert.ok(loading.classList.contains('is-fetching'), 'loading screen enters fetching state');
  assert.ok(loading.querySelector('.loading-art'), 'film picture dim behind');
  assert.ok(loading.querySelector('.wait-buddy'), 'viewer animal large');
  assert.equal(loading.querySelector('.wait-line').textContent, 'Getting this movie ready');
  assert.equal(loading.querySelector('.wait-known').hidden, false);
  assert.equal(loading.querySelector('.wait-elapsed').hidden, true);
  assert.equal(loading.querySelector('.wait-percent').textContent, '37%');
  assert.equal(loading.querySelector('.wait-bar').querySelector('i').style.transform, 'scaleX(0.37)');
  assert.ok(loading.querySelector('.wait-quiet').textContent.includes('starts by itself'));

  // Before 3s: still at 37%. At 3s: polls GET /api/play/{id} -> updates to 72%!
  t.mock.timers.tick(2999);
  await drainMicrotasks(10);
  assert.equal(loading.querySelector('.wait-percent').textContent, '37%', 'does not poll before 3s');
  t.mock.timers.tick(1);
  for (let i = 0; i < 80 && loading.querySelector('.wait-percent').textContent !== '72%'; i++) await new Promise((r) => setImmediate(r));
  assert.equal(loading.querySelector('.wait-percent').textContent, '72%');
  assert.equal(loading.querySelector('.wait-bar').querySelector('i').style.transform, 'scaleX(0.72)');

  // Another 3s -> ready! Animal jumps with wide eyes (data-mood="ready") and stream loads automatically!
  t.mock.timers.tick(3000);
  for (let i = 0; i < 80 && fake.calls.filter((c) => c.method === 'load').length < 1; i++) await new Promise((r) => setImmediate(r));
  assert.equal(loading.querySelector('.wait-buddy').dataset.mood, 'ready');
  assert.equal(fake.calls.filter((c) => c.method === 'load').length, 1, 'starts playing automatically when ready');

  // Now test progress: null -> NEVER shows a made-up percentage, only sentence + elapsed minutes; Back leaves WITHOUT calling DELETE!
  svc.state.fetchingPlan = [
    { status: 'fetching', since: Date.now() - 125000, progress: null },
    { status: 'fetching', since: Date.now() - 125000, progress: null },
  ];
  const fake2 = createFakeCouchPlayer();
  const page2 = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake2 });
  for (let i = 0; i < 80 && !page2.screen.querySelector('.wait-fetch'); i++) await new Promise((r) => setImmediate(r));

  const fetchEl = page2.screen.querySelector('.wait-fetch');
  assert.equal(fetchEl.querySelector('.wait-line').textContent, 'Getting this episode ready');
  assert.equal(fetchEl.querySelector('.wait-known').hidden, true, 'percentage & bar hidden when progress is null');
  assert.equal(fetchEl.querySelector('.wait-elapsed').hidden, false);
  assert.equal(fetchEl.querySelector('.wait-elapsed').textContent, '2 minutes');

  // Press Back while fetching -> leaves screen WITHOUT cancelling on server!
  const cancelsBefore = svc.state.cancelledPlays.length;
  page2.press('Escape');
  await drainMicrotasks(20);
  assert.equal(svc.state.cancelledPlays.length, cancelsBefore, 'Back during fetching MUST NOT call DELETE /api/play/{id}');

  // Test fetching -> failed shows normal error with Back & Something is wrong.
  svc.state.fetchingPlan = [
    { status: 'fetching', since: Date.now(), progress: 0.1 },
    { status: 'failed', reason: 'no_streams' },
  ];
  const page3 = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: createFakeCouchPlayer() });
  for (let i = 0; i < 80 && !page3.screen.querySelector('.wait-fetch'); i++) await new Promise((r) => setImmediate(r));
  t.mock.timers.tick(3000);
  for (let i = 0; i < 80 && !page3.screen.querySelector('.loading-buttons'); i++) await new Promise((r) => setImmediate(r));
  const errBtns = page3.screen.querySelector('.loading-buttons').querySelectorAll('button').map((b) => b.textContent);
  assert.ok(errBtns.includes('Back') && errBtns.includes('Something is wrong'), `failed fetch shows plain error buttons: ${errBtns}`);
  t.mock.timers.reset();
});

test('Part 2 animal moods across all 23 animals: curious -> 20s annoyed -> 60s fainted + peek -> ready jump; NO breathing; light fade vs reduced motion no fade', async (t) => {
  // Check waiting.css has NO breathing keyframes or slow scale pulse.
  const waitingCss = readFileSync(new URL('../site/css/waiting.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  assert.ok(!/@keyframes/i.test(waitingCss), 'waiting.css has no breathing keyframes');
  assert.ok(!/scale\([^)]*0\.9|scale\([^)]*1\.0\d/.test(waitingCss), 'waiting.css has no breathing scale');

  // Verify every one of the 23 animals builds cleanly with open, half-lid, and cross eyes, and zero mouth/body/shading.
  install({ url: 'http://127.0.0.1/' });
  assert.equal(ANIMALS.length, 23);
  for (const animal of ANIMALS) {
    const built = buildWaitingFace(animal, 'own');
    assert.equal(built.host.dataset.animal, animal);
    assert.equal(built.svg.querySelectorAll('.wait-eye-open').length, 2, `${animal}: 2 open eyes`);
    assert.equal(built.svg.querySelectorAll('.wait-eye-half').length, 2, `${animal}: 2 half-lid eyes`);
    assert.equal(built.svg.querySelectorAll('.wait-eye-cross').length, 2, `${animal}: 2 cross eyes`);
    assert.equal(built.svg.querySelectorAll('linearGradient, radialGradient, filter').length, 0, `${animal}: no shading`);
    assert.ok(!built.svg.className.includes('mouth') && !built.svg.querySelector('.animal-mouth'), `${animal}: no mouth`);
  }

  // Full motion mood timeline: curious (0s) -> annoyed (20s) -> fainted (60s) + peek -> ready jump!
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  setLevel('full');
  document.animations = [];
  const fv = new FetchingView({ animal: 'fox', colour: 'own', word: 'movie', since: Date.now(), progress: 0.42 });
  assert.equal(fv.face.host.dataset.mood, 'curious');

  // Curious looks around.
  t.mock.timers.tick(4000);
  assert.ok(document.animations.length > 0, 'curious mode animates looking around');

  // At 20s -> annoyed (ear taps).
  const animsBeforeAnnoyed = document.animations.length;
  t.mock.timers.tick(ANNOYED_MS - 4000);
  assert.equal(fv.face.host.dataset.mood, 'annoyed', 'switches to annoyed at 20s');
  t.mock.timers.tick(1200);
  assert.ok(document.animations.slice(animsBeforeAnnoyed).some((a) => a.target?.classList?.contains('animal-ear-right')), 'annoyed taps an ear');

  // At 60s -> fainted (cross eyes + head tipped sideways) and periodically opens one eye to peek at the number!
  t.mock.timers.tick(FAINTED_MS - ANNOYED_MS - 1200);
  assert.equal(fv.face.host.dataset.mood, 'fainted', 'switches to fainted at 60s');
  assert.equal(fv.face.host.classList.contains('is-peeking'), false);
  t.mock.timers.tick(4600);
  assert.equal(fv.face.host.classList.contains('is-peeking'), true, 'fainted opens one eye to look at the number');
  t.mock.timers.tick(1600);
  assert.equal(fv.face.host.classList.contains('is-peeking'), false, 'eye falls shut again');

  // Earless animal (penguin) also animates cleanly in annoyed mode without error.
  const fvPenguin = new FetchingView({ animal: 'penguin', colour: 'blue', word: 'movie', since: Date.now(), progress: null });
  t.mock.timers.tick(ANNOYED_MS + 1500);
  assert.equal(fvPenguin.face.host.dataset.mood, 'annoyed');
  fvPenguin.stop();

  // Ready -> jumps up with wide eyes!
  const animsBeforeReady = document.animations.length;
  fv.setReady();
  assert.equal(fv.face.host.dataset.mood, 'ready');
  assert.ok(document.animations.slice(animsBeforeReady).some((a) => a.target === fv.face.jump), 'ready plays jump animation');
  fv.stop();

  // Light mode (old TVs): still pictures changing with a short opacity fade, no part animations!
  setLevel('light');
  document.animations = [];
  const fvLight = new FetchingView({ animal: 'owl', colour: 'own', word: 'movie', since: Date.now(), progress: 0.2 });
  t.mock.timers.tick(ANNOYED_MS);
  assert.equal(fvLight.face.host.dataset.mood, 'annoyed');
  assert.equal(document.animations.length, 1, 'light mode runs only the short mood opacity fade');
  assert.ok(document.animations[0].frames.every((f) => 'opacity' in f && !('transform' in f)), 'light mode fade uses opacity only');
  fvLight.stop();

  // Reduced motion (none): still pictures changing with ZERO animations (no fade)!
  setLevel('none');
  document.animations = [];
  const fvNone = new FetchingView({ animal: 'cat', colour: 'own', word: 'movie', since: Date.now(), progress: 0.2 });
  t.mock.timers.tick(FAINTED_MS);
  assert.equal(fvNone.face.host.dataset.mood, 'fainted');
  assert.equal(document.animations.length, 0, 'reduced motion uses zero animations (no fade)');
  fvNone.stop();
  t.mock.timers.reset();
});

test('Part 2 short placeholder stream (< 1/4 length and < 5 min): never shown, never writes place, calls POST /api/play/{id}/check -> fetching or next file, and falls back on 404', async (t) => {
  // Case 1: movie-2001 (118 min = 7080s) returns a 25s purple placeholder -> /check answers "fetching"!
  svc.state.checkPlan = () => ({
    status: 'fetching',
    since: Date.now(),
    progress: 0.55,
    nextSteps: [{ status: 'ready' }],
  });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 1);

  // Player emits time with 25s duration (under 1/4 of 7080s AND under 300s) before playing -> caught immediately!
  fake.emit('time', { currentTime: 0, duration: 25 });
  await waitUntil(() => svc.state.playChecks.length === 1 && page.screen.querySelector('.wait-fetch'));

  assert.equal(document.documentElement.classList.contains('has-video'), false, 'placeholder stream is NEVER shown');
  assert.equal(svc.state.reports.length, 0, 'placeholder stream NEVER reports start or progress');
  assert.ok(fake.calls.some((c) => c.method === 'stop'), 'placeholder stream stopped immediately');
  assert.equal(page.screen.querySelector('.wait-percent').textContent, '55%', 'goes to fetching screen from /check');
  page.press('Escape');
  await waitMs(40);

  // Case 2: /check returns next file immediately (ready with different file) -> plays real movie!
  svc.state.checkPlan = null; // default: rejects short file and hands out next file
  svc.state.playChecks.length = 0;
  svc.state.reports.length = 0;
  const fake2 = createFakeCouchPlayer();
  const page2 = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake2 });
  await waitUntil(() => fake2.calls.filter((c) => c.method === 'load').length === 1);
  const firstStream = fake2.calls[0].source.url;

  // Even if state:'playing' fires synchronously right before time:{duration: 30}, start report is NOT sent!
  fake2.emit('state', { state: 'playing' });
  fake2.emit('time', { currentTime: 0.2, duration: 30 });
  await waitUntil(() => fake2.calls.filter((c) => c.method === 'load').length === 2);
  assert.equal(svc.state.playChecks.length, 1, 'called POST /api/play/{id}/check');
  const loads2 = fake2.calls.filter((c) => c.method === 'load');
  assert.notEqual(loads2[1].source.url, firstStream, 'switched to next file');
  assert.equal(svc.state.reports.length, 0, 'still zero progress reports for rejected short stream');

  // Now real movie (7080s) plays -> reveals video and reports start!
  fake2.emit('time', { currentTime: 1, duration: 7080 });
  fake2.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'));
  assert.equal(document.documentElement.classList.contains('has-video'), true, 'real movie shows cleanly');
  page2.press('Escape');
  await waitMs(40);

  // Case 3: today's service does not have /check (returns 404) -> falls back cleanly to next file via playReject!
  svc.state.disableCheckEndpoint = true;
  svc.state.playChecks.length = 0;
  const fake3 = createFakeCouchPlayer();
  const page3 = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake3 });
  await waitUntil(() => fake3.calls.filter((c) => c.method === 'load').length === 1);
  const urlBefore404 = fake3.calls[0].source.url;
  fake3.emit('time', { currentTime: 0, duration: 40 });
  await waitUntil(() => fake3.calls.filter((c) => c.method === 'load').length === 2);
  assert.equal(svc.state.playChecks.length, 1, 'tried /check first');
  const loads3 = fake3.calls.filter((c) => c.method === 'load');
  assert.notEqual(loads3[1].source.url, urlBefore404, 'fell back to next file when /check returned 404');

  // Boundary: an 11-minute (660s) stream is NOT rejected even when under 1/4 of a 118-minute movie (must be BOTH < 1/4 AND < 10 min).
  fake3.emit('time', { currentTime: 5, duration: 660 });
  fake3.emit('state', { state: 'playing' });
  await waitMs(30);
  assert.equal(svc.state.playChecks.length, 1, '660s (>= 10 min) is NOT treated as short placeholder');
  page3.press('Escape');
});

test('a half-watched movie started from its own card: the card only knows the time left, so the service tells the length and the notice is still caught', async () => {
  svc.state.checkPlan = () => ({ status: 'fetching', since: Date.now(), progress: null });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  const card = () => page.screen.querySelectorAll('.card').find((c) => c.dataset.id === 'movie-2003');
  await waitUntil(card);
  card().click();
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  svc.state.reports.length = 0;

  fake.emit('state', { state: 'playing' });
  fake.emit('time', { currentTime: 40, duration: 120 });
  await waitUntil(() => page.screen.querySelector('.wait-fetch'));
  assert.equal(svc.state.playChecks.length, 1);
  assert.equal(svc.state.reports.length, 0, 'a notice video leaves no place in the movie');
  page.press('Escape');
});
