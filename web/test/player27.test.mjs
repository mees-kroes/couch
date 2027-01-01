// Player 27: phone middle controls, static full duration on the right, top-right end clock,
// reliable resume (place_at + local places + offline stop retry), and phone skip offer while quiet.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { resetBridge } from '../site/js/bridge.js';
import { registerLanguage, resetLanguages } from '../site/js/language.js';
import { setLevel } from '../site/js/motion.js';
import {
  LOCAL_PLACE_FRESH_MS, LOCAL_PLACE_MAX, STOP_MAX_AGE_MS,
  readPendingStops, recentLocalPlace, saveLocalPlace,
} from '../site/js/places.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(fn, what = 'condition', timeoutMs = 4000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

function createPlayer() {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  return {
    platform: 'android',
    calls,
    state,
    loads: () => calls.filter((c) => c.method === 'load').map((c) => c.source),
    seeks: () => calls.filter((c) => c.method === 'seek').map((c) => c.seconds),
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
    load(src) { calls.push({ method: 'load', source: src }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    play() { calls.push({ method: 'play' }); },
    pause() { calls.push({ method: 'pause' }); },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
    setAudioTrack() {},
    setSubtitleTrack() {},
    setExternalSubtitle() {},
    setVolume() {},
    setMuted() {},
    getState: () => ({ ...state }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() {},
  };
}

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });

beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place'];
  resetBridge();
  resetLanguages();
  setLevel(null);
  delete globalThis.CouchAndroid;
  delete globalThis.screen;
});

function deviceToken(household = 'maple') {
  return JSON.stringify({ token: svc.issueToken(household), household, images: IMAGES_PREFIX });
}

async function openReal(path, { view = 'phone', profile = 'maple-nora', lang = null, stored = null, player = createPlayer() } = {}) {
  const qs = `view=${view}&profile=${profile}${lang ? `&lang=${lang}` : ''}`;
  const page = install({ url: `${svc.origin}/?${qs}#${path}`, couchPlayer: player });
  page.stored.set('couch-device', deviceToken('maple'));
  if (stored) {
    for (const [k, v] of Object.entries(stored)) page.stored.set(k, v);
  }
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  if (lang === 'nl') {
    registerLanguage('nl', JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8')));
  }
  await import(`../site/js/main.js?p27=${run++}`);
  return { page, player };
}

async function startPlaying(path, opts = {}) {
  const res = await openReal(path, opts);
  await waitUntil(() => res.player.loads().length === 1, 'initial load');
  return res;
}

const one = (page, sel) => page.screen.querySelector(sel);
const all = (page, sel) => page.screen.querySelectorAll(sel);

// 1. Phone middle controls ---------------------------------------------------

test('1. Phone middle controls: 3 buttons in order on films/episodes, absent on TV/desktop/live TV, bar left has only prev/next', async () => {
  // Phone episode (English)
  const ep = await startPlaying('/play/series-2002/1/2', { view: 'phone' });
  const middle = one(ep.page, '.player-middle');
  assert.ok(middle, 'phone episode has .player-middle');
  const btns = [...middle.querySelectorAll('button')];
  assert.deepEqual(btns.map((b) => b.getAttribute('aria-label')), ['Back 10 s', 'Pause', 'Forward 10 s']);
  assert.ok(btns[0].querySelector('svg.player-jump-icon'), 'back uses .player-jump-icon');
  assert.ok(btns[2].querySelector('svg.player-jump-icon'), 'forward uses .player-jump-icon');
  assert.equal(btns[0].querySelector('.player-middle-num').textContent, '10');
  assert.equal(btns[2].querySelector('.player-middle-num').textContent, '10');
  assert.deepEqual(
    [...one(ep.page, '.player-left').querySelectorAll('button')].map((b) => b.getAttribute('aria-label')),
    ['Previous episode', 'Next episode'],
    'phone episode bar left has only previous and next',
  );
  assert.deepEqual(
    [...one(ep.page, '.player-right').querySelectorAll('button')].map((b) => b.getAttribute('aria-label')),
    ['Audio and subtitles', 'Quality'],
  );
  ep.page.press('Escape');

  // Phone movie (Dutch): left side of bottom bar is empty, Dutch screen-reader labels
  const mov = await startPlaying('/play/movie-2001', { view: 'phone', lang: 'nl' });
  const nlBtns = [...one(mov.page, '.player-middle').querySelectorAll('button')];
  assert.deepEqual(nlBtns.map((b) => b.getAttribute('aria-label')), ['Terug 10 s', 'Pauze', 'Vooruit 10 s']);
  assert.equal(one(mov.page, '.player-left').querySelectorAll('button').length, 0, 'phone movie bar left is empty');
  mov.page.press('Escape');

  // Desktop & TV: no .player-middle, play/pause stays in .player-left
  for (const view of ['desktop', 'tv']) {
    const other = await startPlaying('/play/movie-2001', { view });
    assert.equal(one(other.page, '.player-middle'), null, `${view} has no .player-middle`);
    assert.ok(one(other.page, '.player-left').querySelector('.player-toggle'), `${view} keeps toggle in .player-left`);
    other.page.press('Escape');
  }

  // Phone Live TV: no .player-middle
  svc.state.hasLiveTv = true;
  const live = await openReal('/channel/ch-nl-1', { view: 'phone' });
  await waitUntil(() => one(live.page, '.player.is-live'), 'live player');
  assert.equal(one(live.page, '.player-middle'), null, 'live TV has no .player-middle');
  live.page.press('Escape');
});

test('1b. Phone middle skip taps chain like double tap, keep bar awake, never hide bar, and double-tap still works', async (t) => {
  const { page, player } = await startPlaying('/play/movie-2001', { view: 'phone' });
  player.emit('time', { currentTime: 100, duration: 3600 });
  player.emit('state', { state: 'playing' });

  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const root = one(page, '.player');
  const backBtn = one(page, '.player-middle-back');
  const fwdBtn = one(page, '.player-middle-forward');
  const playBtn = one(page, '.player-middle').querySelector('.player-toggle');
  const jump = one(page, '.player-jump');
  const jumpText = () => one(page, '.player-jump-text')?.textContent;

  // Controls visible while playing; tapping forward does NOT hide bar and resets quiet timer.
  assert.equal(root.classList.contains('is-quiet'), false);
  fwdBtn.click();
  assert.equal(root.classList.contains('is-quiet'), false, 'middle skip tap never hides bar');
  assert.equal(player.seeks().at(-1), 110);
  assert.equal(jump.hidden, false);
  assert.ok(jump.classList.contains('is-forward'));
  assert.equal(jumpText(), '10 s');

  // Consecutive taps within 900 ms add up in the disc.
  t.mock.timers.tick(300);
  fwdBtn.click();
  assert.equal(player.seeks().at(-1), 120);
  assert.equal(jumpText(), '20 s');

  // Tapping again after 3s keeps controls awake (quiet timer is 4s).
  t.mock.timers.tick(3000);
  assert.equal(root.classList.contains('is-quiet'), false);
  backBtn.click();
  assert.equal(player.seeks().at(-1), 110);
  assert.ok(jump.classList.contains('is-back'));
  assert.equal(jumpText(), '10 s');

  t.mock.timers.tick(3000);
  assert.equal(root.classList.contains('is-quiet'), false, 'bar stays up 3s after last tap');
  t.mock.timers.tick(1000);
  assert.equal(root.classList.contains('is-quiet'), true, 'bar goes quiet 4s after last tap');

  // Double-tap on right outer third while quiet still skips 10 s without waking controls.
  const pic = one(page, '.player-picture');
  pic.getBoundingClientRect = () => ({ left: 0, top: 0, width: 360, height: 640 });
  pic.fire('click', { clientX: 310 });
  t.mock.timers.tick(120);
  pic.fire('click', { clientX: 315 });
  assert.equal(root.classList.contains('is-quiet'), true);
  assert.equal(player.seeks().at(-1), 120);
  assert.equal(jumpText(), '10 s');

  // Play/pause toggles and holds bar open when paused.
  pic.fire('click', { clientX: 180 });
  assert.equal(root.classList.contains('is-quiet'), false);
  playBtn.click();
  assert.equal(playBtn.getAttribute('aria-label'), 'Play');
  t.mock.timers.tick(10000);
  assert.equal(root.classList.contains('is-quiet'), false, 'paused keeps controls visible');

  // Opening a menu sets has-panel; error overlay sets has-error.
  one(page, '.player-quality').click();
  assert.equal(root.classList.contains('has-panel'), true);
  one(page, '.player-quality').click();
  assert.equal(root.classList.contains('has-panel'), false);

  t.mock.timers.reset();
  page.press('Escape');
});

// 2. Right-hand time stands still --------------------------------------------

test('2. Right-hand time shows full duration with no minus sign across views and only changes when real length arrives', async () => {
  for (const view of ['phone', 'desktop', 'tv']) {
    const { page, player } = await startPlaying('/play/movie-2001', { view });
    const times = () => [...all(page, '.player-time')].map((n) => n.textContent);

    player.emit('state', { state: 'playing' });
    player.emit('time', { currentTime: 0, duration: 5400 }); // 1:30:00
    assert.deepEqual(times(), ['0:00:00', '1:30:00'], `${view}: full length, no minus`);

    player.emit('time', { currentTime: 615, duration: 5400 }); // 10:15
    assert.deepEqual(times(), ['0:10:15', '1:30:00'], `${view}: right stands still as playback advances`);

    player.emit('time', { currentTime: 4920, duration: 5400 }); // 1:22:00
    assert.deepEqual(times(), ['1:22:00', '1:30:00'], `${view}: right still stands still near end`);

    // Real length changes (e.g. corrected duration from stream) -> right updates to new full length.
    player.emit('time', { currentTime: 4920, duration: 5525 }); // 1:32:05
    assert.deepEqual(times(), ['1:22:00', '1:32:05'], `${view}: updates when real duration changes`);
    page.press('Escape');
  }
});

// 3. Top-right end clock -----------------------------------------------------

test('3. Top-right end clock: excludes credits & auto-skipped parts, moves while paused, updates immediately on jump, hidden when opening/unknown/<1m/live', async (t) => {
  // Series-2002 in fake-service has watched_before: true, parts:
  // recap 0..15, intro 20..80 (60s auto-skip), ads 120..150 (30s auto-skip), credits 2400..2580, preview 2580..2640.
  const fixedNow = new Date(2026, 11, 29, 20, 0, 0).getTime(); // 20:00:00 local
  t.mock.timers.enable({ apis: ['Date', 'setTimeout', 'setInterval'], now: fixedNow });

  const openP = openReal('/play/series-2002/1/2', { view: 'phone' });
  await waitUntil(() => svc.state.playStarts.length >= 1, 'play start');
  const { page, player } = await openP;
  await waitUntil(() => player.loads().length === 1, 'load');

  const ends = one(page, '.player-ends');
  assert.equal(ends.hidden, true, 'hidden while opening and duration unknown');

  // Playing fires before duration is known -> still hidden!
  player.emit('state', { state: 'playing' });
  assert.equal(ends.hidden, true, 'hidden while real length is not known yet');

  // Duration arrives (2700s): credits at 2400s, intro (60s) + ads (30s) auto-skipped -> remaining = 2400 - 0 - 90 = 2310s (38m30s) -> 20:38!
  player.emit('time', { currentTime: 0, duration: 2700 });
  assert.equal(ends.hidden, false);
  assert.equal(ends.textContent, 'Ends at 20:38');

  // Rapid time updates within 1 second do NOT recalculate/rewrite textContent.
  let writes = 0;
  let storedText = ends.textContent;
  Object.defineProperty(ends, 'textContent', {
    get() { return storedText; },
    set(v) { writes += 1; storedText = String(v); },
    configurable: true,
  });
  t.mock.timers.tick(200);
  player.emit('time', { currentTime: 1, duration: 2700 });
  t.mock.timers.tick(200);
  player.emit('time', { currentTime: 2, duration: 2700 });
  assert.equal(writes, 0, 'no write when throttled or unchanged');

  // Jumping via forward button recalculates AT ONCE!
  // Move to 600s (past intro & ads): remaining = 2400 - 600 = 1800s (30m) -> 20:30!
  const range = one(page, '.player-range');
  range.value = '600';
  range.fire('input');
  range.fire('change');
  assert.equal(ends.textContent, 'Ends at 20:30', 'recalculated immediately on jump');
  assert.equal(writes, 1);

  // Pause: wall clock advances 5 minutes -> end clock moves forward 5 minutes to 20:35!
  one(page, '.player-toggle').click();
  t.mock.timers.tick(5 * 60 * 1000);
  assert.equal(ends.textContent, 'Ends at 20:35', 'moves along with clock while paused');

  // Jump to 55 seconds before credits (2345s) -> less than a minute left -> hidden!
  range.value = '2345';
  range.fire('input');
  range.fire('change');
  assert.equal(ends.hidden, true, 'hidden when less than a minute is left');

  // Jump to 60 seconds before credits (2340s) -> shown again!
  range.value = '2340';
  range.fire('input');
  range.fire('change');
  assert.equal(ends.hidden, false, 'shown at 60 seconds left');

  // Midnight wrap: advance clock to 23:40:00, jump to 0s (38m30s left -> 00:18).
  const toLate = new Date(2026, 11, 29, 23, 40, 0).getTime() - Date.now();
  t.mock.timers.tick(toLate);
  range.value = '0';
  range.fire('input');
  range.fire('change');
  assert.equal(ends.textContent, 'Ends at 00:18', '24-hour clock wraps past midnight');

  t.mock.timers.reset();
  page.press('Escape');
});

test('3b. Top-right end clock: Dutch wording, first episode keeps intro time, and Live TV omits it', async (t) => {
  const fixedNow = new Date(2026, 11, 29, 20, 0, 0).getTime(); // 20:00:00 local
  t.mock.timers.enable({ apis: ['Date'], now: fixedNow });

  // Dutch wording check: "Klaar om HH:MM"
  const nlRes = await startPlaying('/play/movie-2001', { view: 'tv', lang: 'nl' });
  nlRes.player.emit('state', { state: 'playing' });
  nlRes.player.emit('time', { currentTime: 0, duration: 5460 }); // 91 min -> 21:31
  assert.equal(one(nlRes.page, '.player-ends').textContent, 'Klaar om 21:31');
  nlRes.page.press('Escape');

  // First episode (watched_before: false on series-2005): intro is NOT auto-skipped, only ad (30s) is!
  const firstEp = await startPlaying('/play/series-2005/1/1', { view: 'desktop' });
  firstEp.player.emit('state', { state: 'playing' });
  // Credits at 2400, ad 30s (auto-skipped), intro 60s (NOT auto-skipped because watched_before=false) -> 2400 - 30 = 2370s (39m30s) -> 20:39
  firstEp.player.emit('time', { currentTime: 0, duration: 2700 });
  assert.equal(one(firstEp.page, '.player-ends').textContent, 'Ends at 20:39', 'first episode does not subtract intro');
  firstEp.page.press('Escape');

  // Auto-skipped intro that viewer chooses "Watch it" on is no longer subtracted from end clock!
  const watchedIntro = await startPlaying('/play/series-2002/1/2', { view: 'desktop' });
  watchedIntro.player.emit('state', { state: 'playing' });
  watchedIntro.player.emit('time', { currentTime: 0, duration: 2700 });
  assert.equal(one(watchedIntro.page, '.player-ends').textContent, 'Ends at 20:38');
  watchedIntro.player.emit('time', { currentTime: 25, duration: 2700 }); // auto-skips intro (20..80 -> 80), shows "Watch it"
  one(watchedIntro.page, '.player-offer').querySelector('button').click(); // back to 20s, intro is now wanted
  // Remaining from 20s to 2400s minus only ad (30s) = 2350s (39m10s) -> 20:39
  assert.equal(one(watchedIntro.page, '.player-ends').textContent, 'Ends at 20:39', 'wanted intro is included in end clock');
  watchedIntro.page.press('Escape');

  // Live TV has no .player-ends at all
  svc.state.hasLiveTv = true;
  const live = await openReal('/channel/ch-nl-1', { view: 'tv' });
  await waitUntil(() => one(live.page, '.player.is-live'), 'live player');
  assert.equal(one(live.page, '.player-ends'), null, 'live TV has no end clock');
  live.page.press('Escape');

  t.mock.timers.reset();
});

// 4. Coming back where you left, always --------------------------------------

test('4a. Start place priority: redrawn > local (<10m) > place_at > old-service fallback; >=0.98 and <5s start at 0; quality switch keeps live position', async () => {
  const DURATION = 3000;

  // Scenario A: leave episode after 80s (even with network down on stop) -> play again -> starts at 80s via local place!
  svc.state.placeAt = 0; // service still thinks 0
  const first = await startPlaying('/play/series-2002/1/2');
  first.player.emit('time', { currentTime: 80, duration: DURATION });
  first.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report');
  svc.state.awayNetworkDrop = true;
  first.page.press('Escape'); // leaves player -> writes couch-places, stop fails network
  const savedPlacesRaw = first.page.stored.get('couch-places');
  assert.ok(savedPlacesRaw, 'local place written on leave');
  assert.doesNotMatch(savedPlacesRaw, /Harbour of Glass|Low Tide/, 'never stores film or episode names');

  svc.state.awayNetworkDrop = false;
  const second = await startPlaying('/play/series-2002/1/2', { stored: { 'couch-places': savedPlacesRaw } });
  assert.equal(second.player.loads()[0].startTime, 80, 'resumes at 80s from local device (<10m)');
  assert.equal(second.player.loads()[0].startPart, undefined);
  second.page.press('Escape');

  // Different episode (S1 E3) does NOT use S1 E2 local place; different person (Milo) does NOT use Nora's local place!
  svc.state.placeAt = 0.4;
  const diffEp = await startPlaying('/play/series-2002/1/3', { stored: { 'couch-places': savedPlacesRaw } });
  assert.equal(diffEp.player.loads()[0].startPart, 0.4, 'different episode uses place_at, not S1E2 local place');
  diffEp.page.press('Escape');

  const diffPerson = await startPlaying('/play/series-2002/1/2', { profile: 'maple-milo', stored: { 'couch-places': savedPlacesRaw } });
  assert.equal(diffPerson.player.loads()[0].startPart, 0.4, 'different person does not use Nora local place');
  diffPerson.page.press('Escape');

  // Local place older than 10 minutes is ignored -> falls through to place_at!
  const stalePlaces = JSON.parse(savedPlacesRaw);
  stalePlaces['maple-nora'][0].t = Date.now() - LOCAL_PLACE_FRESH_MS - 1000;
  svc.state.placeAt = 0.55;
  const afterStale = await startPlaying('/play/series-2002/1/2', { stored: { 'couch-places': JSON.stringify(stalePlaces) } });
  assert.equal(afterStale.player.loads()[0].startPart, 0.55, 'expired local place falls through to place_at');
  afterStale.page.press('Escape');

  // Rule 1 (isRedrawn) beats both local place and place_at!
  const redrawnSession = JSON.stringify({
    profileId: 'maple-nora',
    stack: [
      { route: { name: 'home' }, snap: null },
      { route: { name: 'play', id: 'series-2002', s: 1, e: 2 }, snap: { view: 'phone', player: { at: 420, t: Date.now() - 2000, paused: false, stopped: false } } },
    ],
    titleId: 'series-2002',
    at: Date.now() - 2000,
  });
  const redrawnPlayer = createPlayer();
  const redrawnPage = install({ url: `${svc.origin}/?view=phone`, couchPlayer: redrawnPlayer });
  redrawnPage.stored.set('couch-device', deviceToken('maple'));
  const olderPlaces = JSON.parse(savedPlacesRaw);
  olderPlaces['maple-nora'][0].t = Date.now() - 9000; // from before this screen was left
  redrawnPage.stored.set('couch-places', JSON.stringify(olderPlaces));
  redrawnPage.stored.set('couch-session', redrawnSession);
  await import(`../site/js/main.js?p27=${run++}`);
  await waitUntil(() => one(redrawnPage, '.player.is-waiting'), 'the same film, paused');
  assert.equal(redrawnPlayer.loads().length, 0, 'nothing plays before somebody presses Play');
  one(redrawnPage, '.player-toggle').click();
  assert.equal(one(redrawnPage, '.player.is-waiting'), null);
  await waitUntil(() => redrawnPlayer.loads().length === 1, 'redrawn load');
  assert.equal(redrawnPlayer.loads()[0].startTime, 420, 'isRedrawn keeps its own place');
  assert.equal(redrawnPlayer.loads()[0].startPart, undefined);
  redrawnPage.press('Escape');

  // Rule 3: place_at >= 0.98 counts as finished -> starts at 0!
  svc.state.placeAt = 0.98;
  const finished = await startPlaying('/play/movie-2003');
  assert.equal(finished.player.loads()[0].startTime, 0);
  assert.equal(finished.player.loads()[0].startPart, undefined);
  finished.page.press('Escape');

  // Rule 3: place_at resulting in < 5 seconds -> starts at 0!
  svc.state.placeAt = 0.0005; // 0.0005 * 6600s = 3.3s < 5s
  const tiny = await startPlaying('/play/movie-2003');
  assert.equal(tiny.player.loads()[0].startTime, 0);
  assert.equal(tiny.player.loads()[0].startPart, undefined);
  tiny.page.press('Escape');

  // Rule 3: place_at < 5s when expectedDuration wasn't known upfront -> goToPlace sees < 5s and stays at 0!
  svc.state.placeAt = 0.001; // on movie-2001 (expected_ms null, duration 3000s -> 3s < 5s)
  const tinyUnknown = await startPlaying('/play/movie-2001');
  tinyUnknown.player.emit('time', { currentTime: 0, duration: 3000 });
  assert.deepEqual(tinyUnknown.player.seeks(), [], 'under 5s does not seek');
  tinyUnknown.page.press('Escape');

  // Rule 4: service with "place" in `can` and absent place_at -> begins at 0 (ignores stale store.progress)!
  svc.state.placeAt = undefined;
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place'];
  const cachedHealth = JSON.stringify({ is_ok: true, can: svc.state.can });
  const newSvcAbsent = await startPlaying('/play/movie-2003', { stored: { 'couch-cache:maple:health': cachedHealth } });
  assert.equal(newSvcAbsent.player.loads()[0].startTime, 0, 'new service absent place_at means zero');
  assert.equal(newSvcAbsent.player.loads()[0].startPart, undefined);
  newSvcAbsent.page.press('Escape');

  // Rule 4: older service WITHOUT "place" in `can` and absent place_at -> falls back to store.progress / title place (0.62)!
  svc.state.placeAt = undefined;
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once'];
  const oldSvcFallback = await startPlaying('/play/movie-2003');
  assert.equal(oldSvcFallback.player.loads()[0].startPart, 0.62, 'older service falls back to remembered progress');
  oldSvcFallback.page.press('Escape');

  // Mid-playback quality switch does NOT jump back to place_at!
  svc.state.placeAt = 0.1;
  const sw = await startPlaying('/play/movie-2001', { view: 'desktop' });
  sw.player.emit('time', { currentTime: 300, duration: 3000 }); // settles initial place_at (0.1 * 3000)
  sw.player.emit('state', { state: 'playing' });
  sw.player.emit('time', { currentTime: 900, duration: 3000 }); // live playback now at 900s
  one(sw.page, '.player-quality').click();
  all(sw.page, '.quality')[1].click();
  await waitUntil(() => sw.player.loads().length === 2, 'switched file');
  assert.equal(sw.player.loads()[1].startTime, 900, 'quality switch stays at live position 900s');
  assert.equal(sw.player.loads()[1].startPart, undefined);
  sw.page.press('Escape');
});

test('4b. Local places: written on page hidden & every 15s while playing, capped at 20 per person, no film names', async (t) => {
  // Unit check: cap at 20 entries per person, never loses newest, evicts oldest.
  install();
  const base = 1_700_000_000_000;
  for (let i = 1; i <= 25; i++) {
    saveLocalPlace('p1', { id: `film-${i}`, at: i * 10, total: 3600 }, base + i * 1000);
  }
  const stored = JSON.parse(localStorage.getItem('couch-places'));
  assert.equal(stored.p1.length, LOCAL_PLACE_MAX, 'capped at 20 entries');
  assert.equal(recentLocalPlace('p1', { id: 'film-25' }, base + 26000)?.at, 250);
  assert.equal(recentLocalPlace('p1', { id: 'film-1' }, base + 26000), null, 'oldest evicted');

  // Integration: written every 15s while playing and on visibilitychange hidden.
  const { page, player } = await startPlaying('/play/movie-2001', { view: 'phone' });
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  player.emit('time', { currentTime: 45, duration: 3600 });
  player.emit('state', { state: 'playing' });
  assert.equal(page.stored.get('couch-places'), undefined, 'not written before 15s or hide/leave');

  t.mock.timers.tick(15000);
  assert.equal(JSON.parse(page.stored.get('couch-places'))['maple-nora'][0].at, 45, 'written after 15s while playing');

  player.emit('time', { currentTime: 120, duration: 3600 });
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(JSON.parse(page.stored.get('couch-places'))['maple-nora'][0].at, 120, 'written when page is hidden');
  assert.doesNotMatch(page.stored.get('couch-places'), /Lantern Maker/);

  t.mock.timers.reset();
  page.press('Escape');
});

test('4c. Lost stop reports retry on online, visibilitychange, and next page start; drop on 4xx; cap 5 & 6h oldest-first; never send older after newer', async () => {
  // 1. Offline on leave -> queued -> sent when `online` fires!
  const first = await startPlaying('/play/movie-2001', { view: 'phone' });
  first.player.emit('time', { currentTime: 80, duration: 3600 });
  first.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start sent');

  svc.state.reportPlan = (rec, body) => (body.event === 'stop' ? 'drop' : null);
  first.page.press('Escape');
  await waitMs(60);
  assert.equal(svc.state.reports.filter((r) => r.event === 'stop').length, 0, 'stop failed offline');
  assert.equal(JSON.parse(first.page.stored.get('couch-stops')).length, 1, 'stop kept in localStorage');

  // Network returns and `online` fires -> stop is delivered!
  svc.state.reportPlan = null;
  first.page.window.fire('online');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'stop'), 'stop retried on online');
  assert.equal(svc.state.reports.find((r) => r.event === 'stop').position_ms, 80000);
  await waitUntil(() => !first.page.stored.get('couch-stops'), 'queue cleared after delivery');

  // 2. Retries when page becomes visible!
  svc.state.reports.length = 0;
  const second = await startPlaying('/play/movie-2004', { view: 'phone' });
  second.player.emit('time', { currentTime: 95, duration: 3600 });
  second.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start 2');
  svc.state.reportPlan = (rec, body) => (body.event === 'stop' ? 'drop' : null);
  second.page.press('Escape');
  await waitMs(60);
  assert.equal(JSON.parse(second.page.stored.get('couch-stops')).length, 1);

  svc.state.reportPlan = null;
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'stop' && r.position_ms === 95000), 'stop retried on visible');

  // 3. Dropped on any 4xx (never queued/retried)!
  svc.state.reports.length = 0;
  const third = await startPlaying('/play/movie-2001', { view: 'phone' });
  third.player.emit('time', { currentTime: 110, duration: 3600 });
  third.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start 3');
  let stopAttempts = 0;
  svc.state.reportPlan = (rec, body) => {
    if (body.event === 'stop') { stopAttempts += 1; return { status: 400, body: { error: 'bad_request' } }; }
    return null;
  };
  third.page.press('Escape');
  await waitUntil(() => stopAttempts === 1, '400 attempted');
  await waitMs(40);
  assert.equal(third.page.stored.get('couch-stops'), undefined, 'dropped on 4xx');

  // 4. Next start of the page: at most 5 waiting, at most 6 hours old, oldest first, 4xx dropped without blocking later ones!
  const now = Date.now();
  svc.state.reports.length = 0;
  svc.state.reportPlan = (rec, body) => (body.event === 'stop' ? 'drop' : null);
  let carriedStops = undefined;
  for (let i = 0; i < 6; i++) {
    const p = await startPlaying(`/play/movie-${2007 + i}`, {
      view: 'phone',
      stored: carriedStops ? { 'couch-stops': carriedStops } : undefined,
    });
    p.player.emit('time', { currentTime: (i + 1) * 100, duration: 3600 });
    p.player.emit('state', { state: 'playing' });
    await waitUntil(() => svc.state.reports.some((r) => r.event === 'start' && r.titleId === `movie-${2007 + i}`), `start ${i}`);
    p.page.press('Escape');
    await waitMs(40);
    carriedStops = p.page.stored.get('couch-stops');
  }
  const queuedBeforeRestart = JSON.parse(carriedStops);
  assert.equal(queuedBeforeRestart.length, 5, 'capped at 5 waiting');
  assert.deepEqual(queuedBeforeRestart.map((x) => x.body.position_ms), [200000, 300000, 400000, 500000, 600000], 'kept 5 newest, oldest first');

  // Make the first of those 5 expired (> 6 hours old), and make the second return 404 (4xx).
  queuedBeforeRestart[0].t = now - STOP_MAX_AGE_MS - 5000;
  const drop404PlayId = queuedBeforeRestart[1].playId;
  svc.state.reports.length = 0;
  svc.state.reportPlan = (rec, body) => {
    if (body.event === 'stop' && rec.playId === drop404PlayId) return { status: 404, body: { error: 'unknown_play' } };
    return null;
  };
  const restarted = await openReal('/home', {
    view: 'phone',
    stored: { 'couch-stops': JSON.stringify(queuedBeforeRestart) },
  });
  await waitUntil(() => svc.state.reports.filter((r) => r.event === 'stop').length === 3, 'remaining 3 stops flushed at startup');
  assert.deepEqual(
    svc.state.reports.filter((r) => r.event === 'stop').map((r) => r.position_ms),
    [400000, 500000, 600000],
    'flushed oldest first; expired (>6h) skipped and 404 dropped without blocking the rest',
  );
  await waitUntil(() => !restarted.page.stored.get('couch-stops'), 'queue empty after flush');

  // 5. Never send an older place of the same film after a newer one was sent!
  svc.state.reports.length = 0;
  svc.state.reportPlan = (rec, body) => (body.event === 'stop' ? 'drop' : null);
  const older = await startPlaying('/play/movie-2001', { view: 'phone' });
  older.player.emit('time', { currentTime: 80, duration: 3600 });
  older.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'older start');
  older.page.press('Escape');
  await waitMs(40);
  const oldQueue = older.page.stored.get('couch-stops');
  assert.equal(JSON.parse(oldQueue).length, 1);

  // Queue an older stop (t - 5000) for movie-2001 AFTER a newer play of movie-2001 already reported at t.
  svc.state.reports.length = 0;
  svc.state.reportPlan = null;
  const freshPlay = await startPlaying('/play/movie-2001', { view: 'phone' });
  freshPlay.player.emit('time', { currentTime: 250, duration: 3600 });
  freshPlay.player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'newer start sent');
  await waitMs(80); // the page also has to hear that it arrived
  const olderItem = JSON.parse(oldQueue)[0];
  olderItem.t = Date.now() - 5000;
  freshPlay.page.stored.set('couch-stops', JSON.stringify([olderItem]));
  freshPlay.page.window.fire('online');
  await waitMs(60);
  assert.equal(svc.state.reports.filter((r) => r.event === 'stop' && r.position_ms === 80000).length, 0, 'older stop is never sent after newer report');
  assert.equal(readPendingStops().length, 0, 'stale older stop dropped');
  freshPlay.page.press('Escape');
});

// 5. Skip intro on a phone ---------------------------------------------------

test('5. Phone skip offer stays visible and tappable while bar is hidden, does not wake bar, and clears safe area / middle / timeline', async (t) => {
  // series-2005 has watched_before: false -> intro (20..80s) gets "Skip intro" button!
  const { page, player } = await startPlaying('/play/series-2005/1/1', { view: 'phone' });
  const root = one(page, '.player');
  const offer = one(page, '.player-offer');
  const bottom = one(page, '.player-bottom');

  assert.equal(bottom.contains(offer), false, '.player-offer is outside .player-bottom on phone so .is-quiet never hides it');
  assert.equal(offer.parentNode, root, '.player-offer is a direct child of .player on phone');
  assert.equal(offer.hidden, true, 'hidden when nothing is offered');

  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  player.emit('time', { currentTime: 16, duration: 2700 }); // between recap and intro
  player.emit('state', { state: 'playing' });
  t.mock.timers.tick(4000);
  assert.equal(root.classList.contains('is-quiet'), true, 'bar auto-hides after 4s');

  // Entering the intro while bar is hidden: offer appears WITHOUT waking the bar!
  player.emit('time', { currentTime: 25, duration: 2700 });
  assert.equal(root.classList.contains('is-quiet'), true, 'bar stays hidden when intro arrives on phone');
  assert.equal(offer.hidden, false, 'offer is visible while bar is hidden');
  assert.equal(offer.textContent, 'Skip intro');

  // Tapping Skip intro skips to end of intro (80s) without waking or toggling the bar!
  offer.querySelector('button').click();
  assert.equal(player.seeks().at(-1), 80, 'skipped to end of intro');
  assert.equal(offer.hidden, true, 'offer hides after skip');
  assert.equal(root.classList.contains('is-quiet'), true, 'tapping offer did not toggle controls');

  // Recap offer while bar IS visible: bar still auto-hides after 4s while offer stays visible!
  const pic = one(page, '.player-picture');
  pic.getBoundingClientRect = () => ({ left: 0, top: 0, width: 360, height: 640 });
  pic.fire('click', { clientX: 180 });
  assert.equal(root.classList.contains('is-quiet'), false);
  player.emit('time', { currentTime: 5, duration: 2700 }); // inside recap (0..15s)
  assert.equal(offer.hidden, false);
  assert.equal(offer.textContent, 'Skip recap');
  t.mock.timers.tick(4000);
  assert.equal(root.classList.contains('is-quiet'), true, 'bar hides after 4s while recap offer stays visible');
  assert.equal(offer.hidden, false);

  t.mock.timers.reset();
  page.press('Escape');
});

test('5b. CSS invariants: phone middle sizing, safe-area skip offer, 360px upright wrapping, and Chromium 56 TV safety', () => {
  const playerCss = readFileSync(new URL('../site/css/player.css', import.meta.url), 'utf8');
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');

  // Middle buttons dimensions & spacing & pressed scale
  assert.match(playerCss, /\.phone \.player-middle \{[^}]*gap: 24px;[^}]*transition: opacity/);
  assert.match(playerCss, /@container \(min-width: 620px\)[\s\S]*\.phone \.player-middle \{ gap: 40px; \}/);
  assert.match(playerCss, /\.phone \.player-middle \.player-toggle \{ width: 80px; height: 80px; \}/);
  assert.match(playerCss, /\.phone \.player-middle \.player-toggle \.icon \{ width: 52px; height: 52px; \}/);
  assert.match(playerCss, /\.phone \.player-middle-skip \{ width: 64px; height: 64px;/);
  assert.match(playerCss, /\.phone \.player-middle-btn:active, \.phone \.player-middle-btn\.is-pressed \{ transform: scale\(0\.92\); \}/);
  assert.match(playerCss, /\.phone \.player-picture::after \{[^}]*rgba\(0, 0, 0, 0\.35\)/);

  // Skip offer safe area & z-index above middle/bottom in upright and landscape
  assert.match(playerCss, /\.phone \.player-offer \{[^}]*right: calc\(16px \+ env\(safe-area-inset-right\)\);[^}]*bottom: calc\(24px \+ env\(safe-area-inset-bottom\)\);[^}]*z-index: 3;/);
  assert.match(playerCss, /@container \(min-width: 620px\)[\s\S]*\.phone \.player-offer \{[^}]*right: calc\(20px \+ env\(safe-area-inset-right\)\);[^}]*bottom: calc\(16px \+ env\(safe-area-inset-bottom\)\);/);

  // TV end clock >= 28px and Chromium 56 safe
  assert.match(playerCss, /\.tv \.player-ends \{[^}]*font-size: (2[89]|[3-9]\d)px;/);
  for (const src of [playerCss, tvCss]) {
    for (const [line] of src.matchAll(/^\.tv[^\n]*\.player-(?:ends|top)[^\n]*$/gm)) {
      assert.doesNotMatch(line, /\b(?:inset|gap)\s*:|:is\(/, `TV rule not Chromium 56 safe: ${line}`);
    }
  }
});
