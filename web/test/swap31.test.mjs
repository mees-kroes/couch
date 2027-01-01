// Seamless version swap (swap31): preparing /next, warming on menu open, swapping without a dark picture,
// atomic takeover at swapped, swapfailed rollback, interactions during swap, older apps, and HTML5 two-video web player.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { resetBridge } from '../site/js/bridge.js';
import { diary } from '../site/js/diary.js';
import { setLevel } from '../site/js/motion.js';
import { source } from '../site/js/source.js';
import { Trailer } from '../site/js/trailer.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
const realNow = Date.now.bind(Date);
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(fn, what = 'condition', timeoutMs = 4000) {
  const start = realNow();
  while (realNow() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

const flush = async (n = 8) => {
  for (let i = 0; i < n; i += 1) await new Promise((r) => setImmediate(r));
};

// Pretend native/shell player supporting canSwap, warm, swap (or old player when withSwap: false).
function createSwapPlayer({ withSwap = true, platform = 'android' } = {}) {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  const player = {
    platform,
    calls,
    state,
    loads: () => calls.filter((c) => c.method === 'load').map((c) => c.source),
    warms: () => calls.filter((c) => c.method === 'warm').map((c) => c.source),
    swaps: () => calls.filter((c) => c.method === 'swap').map((c) => c.source),
    seeks: () => calls.filter((c) => c.method === 'seek').map((c) => c.seconds),
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    canPlayLive: () => true,
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      if (event === 'swapped' && typeof payload.currentTime === 'number') state.currentTime = payload.currentTime;
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
    load(source) { calls.push({ method: 'load', source }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    play() { calls.push({ method: 'play' }); },
    pause() { calls.push({ method: 'pause' }); },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
    setAudioTrack(id) { calls.push({ method: 'setAudioTrack', id }); },
    setSubtitleTrack(id) { calls.push({ method: 'setSubtitleTrack', id }); },
    setExternalSubtitle(url) { calls.push({ method: 'setExternalSubtitle', url }); },
    setVolume(v) { calls.push({ method: 'setVolume', v }); },
    setMuted(m) { calls.push({ method: 'setMuted', m }); },
    getState: () => ({ ...state }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() {},
  };
  if (withSwap) {
    player.canSwap = () => true;
    player.warm = (source) => { calls.push({ method: 'warm', source }); };
    player.swap = (source) => { calls.push({ method: 'swap', source }); };
  }
  return player;
}

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });

function startAnew({ can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place', 'next'] } = {}) {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  svc.state.can = can;
  resetBridge();
  diary.reset();
  setLevel('light');
  delete globalThis.CouchAndroid;
  delete globalThis.CouchTizenHost;
}

beforeEach(() => { startAnew(); });

const LENGTH = 6000;
const AT = 1200;
const nameOf = (source) => source?.url?.split('/').pop().replace(/\.\w+$/, '') ?? null;
const freeze = (t) => t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: realNow() });

// A question of the last second is still on its way to the service, and so is its answer: the page counts from that.
const askedNext = (times) => waitUntil(() => svc.state.nextCalls.length >= times, `/next, ${times} times`);
let unanswered = 0;
const { fetch: realFetch } = globalThis;
globalThis.fetch = (...args) => { unanswered += 1; return realFetch(...args).finally(() => { unanswered -= 1; }); };
async function answered() {
  await waitUntil(() => unanswered === 0, 'the answer');
  await waitMs(30);
}

async function seconds(t, count, each = () => {}) {
  for (let i = 0; i < count; i += 1) {
    t.mock.timers.tick(1000);
    each(i + 1);
    await waitMs(5);
  }
}

function goesOn(player, at = AT, duration = LENGTH) {
  player.emit('time', { currentTime: at, duration });
  player.emit('state', { state: 'playing' });
}

async function watching(versions = [['best', 'full_hd', true], ['small', 'full_hd', true], ['third', 'hd', true]], {
  view = 'tv', path = '/play/movie-2004', withSwap = true, player = createSwapPlayer({ withSwap }),
} = {}) {
  svc.state.versions = versions;
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora#${path}`, couchPlayer: player });
  globalThis.matchMedia = () => ({ matches: true });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?swap31=${run++}`);
  await waitUntil(() => player.loads().length === 1, 'initial load');
  goesOn(player);
  return { page, player };
}

async function openBeforePlaying(versions, {
  view = 'tv', path = '/play/movie-2004', withSwap = true, player = createSwapPlayer({ withSwap }),
} = {}) {
  svc.state.versions = versions;
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora#${path}`, couchPlayer: player });
  globalThis.matchMedia = () => ({ matches: true });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?swap31=${run++}`);
  await waitUntil(() => player.loads().length === 1, 'initial load');
  return { page, player };
}

// 1. /next preparation timing, target choice, retries, non-blocking, and exclusions ---

test('1a. asks /next 8 s after first picture for nextVideo, again 8 s after version change, and not without next capability', async (t) => {
  // 'far' is in same quality but NOT instant -> nextVideo picks 'small' (ready in another quality) over download 'far'!
  const versions = [['best', 'full_hd', true], ['far', 'full_hd', false], ['small', 'hd', true], ['third', 'sd', true]];
  const { page: page2, player: p2 } = await openBeforePlaying(versions);

  freeze(t);
  goesOn(p2);
  await seconds(t, 7);
  assert.equal(svc.state.nextCalls.length, 0, 'not asked before 8 s');
  await seconds(t, 1);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1, 'asked at 8 s');
  assert.equal(svc.state.nextCalls[0].file, 'small', 'asks for nextVideo (ready version before download)');
  assert.equal(p2.warms().length, 0, 'preparing never warms by itself');

  // Switch to 'small', then 8 s after swapped asks /next for 'third'!
  page2.screen.querySelector('.player-quality').click();
  page2.screen.querySelector('.panel-try').click();
  await waitUntil(() => p2.swaps().length === 1, 'swap to small');
  p2.emit('swapped', { currentTime: AT + 1 });
  p2.emit('time', { currentTime: AT + 1, duration: LENGTH });
  p2.emit('state', { state: 'playing' });

  await seconds(t, 7);
  assert.equal(svc.state.nextCalls.length, 1, 'not asked again before 8 s after version change');
  await seconds(t, 1);
  await askedNext(2);
  assert.equal(svc.state.nextCalls.length, 2, 'asked again 8 s after version change');
  assert.equal(svc.state.nextCalls[1].file, 'third');
  t.mock.timers.reset();
  page2.press('Escape');

  // Without 'next' capability in /api/health, nothing is asked.
  startAnew({ can: ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place'] });
  const { page: page3, player: p3 } = await openBeforePlaying(versions);
  assert.equal(source.can('next'), false);
  freeze(t);
  goesOn(p3);
  await seconds(t, 15);
  assert.equal(svc.state.nextCalls.length, 0, 'nothing asked when service lacks next');
  t.mock.timers.reset();
  page3.press('Escape');
});

test('1b. /next is asked for a film, but never for live TV or trailers', async (t) => {
  // First verify a film asks /next when service advertises 'next', while live TV and trailers do not.
  const film = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  assert.equal(source.can('next'), true, 'health advertised next capability');
  freeze(t);
  goesOn(film.player);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1, 'regular film asks /next');
  t.mock.timers.reset();
  film.page.press('Escape');

  svc.state.nextCalls.length = 0;
  svc.state.hasLiveTv = true;
  const livePlayer = createSwapPlayer();
  const livePage = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/channel/ch-nl-1`, couchPlayer: livePlayer });
  globalThis.matchMedia = () => ({ matches: true });
  livePage.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?swap31=${run++}`);
  await waitUntil(() => livePlayer.loads().length === 1, 'live load');
  freeze(t);
  livePlayer.emit('state', { state: 'playing' });
  await seconds(t, 15);
  assert.equal(svc.state.nextCalls.length, 0, 'never asked for live TV');
  assert.equal(livePlayer.warms().length, 0);

  // Trailer uses YouTube iframe, never calls /next.
  const slot = document.createElement('div');
  const trailer = new Trailer(slot, () => {});
  trailer.start('AAAAAAAAAAA', { asked: true });
  await seconds(t, 15);
  assert.equal(svc.state.nextCalls.length, 0, 'never asked for trailers');
  trailer.stop();
  t.mock.timers.reset();
  livePage.press('Escape');
});

test('1c. failed /next shows nothing and retries once 30 s later; status none does not retry', async (t) => {
  svc.state.nextPlan = [
    { status: 500, body: { error: 'internal' } },
    { status: 500, body: { error: 'internal' } },
  ];
  const { page, player } = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]]);

  freeze(t);
  goesOn(player);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1, 'first /next attempt at 8 s');
  await answered();
  assert.ok(!page.screen.querySelector('.away-bar'), 'failed /next never shows away bar');
  await seconds(t, 29);
  assert.equal(svc.state.nextCalls.length, 1, 'no retry before 30 s');
  await seconds(t, 1);
  await askedNext(2);
  assert.equal(svc.state.nextCalls.length, 2, 'retried once 30 s later');
  await seconds(t, 60);
  assert.equal(svc.state.nextCalls.length, 2, 'only retried once');
  t.mock.timers.reset();
  page.press('Escape');

  // status: 'none' (e.g. pretender turned out not ready) is not a failure -> does NOT retry after 30 s.
  startAnew();
  svc.state.pretenders = ['small'];
  const noneCase = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  freeze(t);
  goesOn(noneCase.player);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1, 'asked once');
  await seconds(t, 45);
  assert.equal(svc.state.nextCalls.length, 1, 'status none does not retry');
  t.mock.timers.reset();
  noneCase.page.press('Escape');
});

test('1d. pressing Try another one while /next is still busy sends /reject at once', async (t) => {
  let releaseNext;
  const nextHold = new Promise((resolve) => { releaseNext = resolve; });
  svc.state.nextPlan = async () => { await nextHold; return null; };
  const { page, player } = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  freeze(t);
  goesOn(player);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1, '/next is now in flight');
  t.mock.timers.reset();

  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => svc.state.rejects.length === 1 && player.swaps().length === 1, '/reject and swap go out immediately while /next is still busy');
  assert.equal(nameOf(player.swaps()[0]), 'small');
  releaseNext();
  await waitMs(20);
  page.press('Escape');
});

// 2. Menu open -> warm; menu close without press -> warm(null) after 20 s; never for next episode ---

test('2. menu open warms prepared version at current second, closes -> warm(null) after 20 s; next episode never warms', async (t) => {
  svc.state.chosenBytes = 4_500_000_000;
  const { page, player } = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]], { path: '/play/series-2002/1/2' });

  freeze(t);
  goesOn(player, AT, 2700);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1);
  await answered();
  assert.equal(player.warms().length, 0, 'no warm before menu opens');

  // Quality menu opens -> warm with prepared stream at current second!
  player.emit('time', { currentTime: AT + 12, duration: 2700 });
  page.screen.querySelector('.player-quality').click();
  assert.equal(player.warms().length, 1, 'warmed when quality menu opens');
  assert.equal(nameOf(player.warms()[0]), 'small');
  assert.equal(player.warms()[0].startTime, AT + 12);
  assert.equal(player.warms()[0].bytes, 4_500_000_000);
  assert.equal(player.warms()[0].seconds, 2700);

  // Close menu without a press -> 19 s later still warm, 20 s later warm(null)!
  page.press('Escape');
  await seconds(t, 19);
  assert.equal(player.warms().length, 1, 'still warm before 20 s');
  await seconds(t, 1);
  assert.equal(player.warms().length, 2, 'released at 20 s');
  assert.equal(player.warms()[1], null, 'warm(null) called');

  // Languages menu opens -> also warms! Reopening cancels pending release.
  page.screen.querySelector('.player-languages').click();
  assert.equal(player.warms().length, 3, 'warmed when languages menu opens');
  assert.equal(nameOf(player.warms()[2]), 'small');
  page.press('Escape');
  await seconds(t, 10);
  page.screen.querySelector('.player-quality').click();
  await seconds(t, 15);
  assert.equal(player.warms().length, 4, 'reopened before 20 s: refreshed warm, never sent warm(null)');
  assert.equal(nameOf(player.warms()[3]), 'small');
  page.press('Escape');
  await seconds(t, 20);
  assert.equal(player.warms().at(-1), null, 'warm(null) 20 s after final close');

  // Next episode card at credits NEVER calls warm!
  const beforeCard = player.warms().length;
  player.emit('time', { currentTime: 2410, duration: 2700 });
  assert.ok(page.screen.querySelector('.next'), 'next episode card visible');
  assert.equal(player.warms().length, beforeCard, 'next episode card does not warm');
  t.mock.timers.reset();
  page.press('Escape');
});

// 3. Press -> film goes on, no is-opening, no state change until swapped, atomic switch at swapped ---

test('3. pressing Try another one keeps film going with no is-opening, nothing changes until swapped, then all switches in one go', async () => {
  svc.state.extraSubtitles = {
    'sub-best': 'WEBVTT\n\n00:00:01.000 --> 00:30:00.000\nLine from best\n',
    'sub-small': 'WEBVTT\n\n00:00:01.000 --> 00:30:00.000\nLine from small\n',
  };
  svc.state.fileMeta = {
    best: {
      audio: [{ index: 1, track: 0, language: 'en', is_default: true }],
      subtitles: [{ language: 'en', tracks: [{ id: 'sub-best', origin: 'matched', url: '/api/subtitles/sub-best', is_forced: false, is_sdh: false, is_synced: true }] }],
      default_subtitle: 'sub-best',
    },
    small: {
      audio: [{ index: 1, track: 0, language: 'en', is_default: true }, { index: 2, track: 1, language: 'nl', is_default: false }],
      subtitles: [{ language: 'en', tracks: [{ id: 'sub-small', origin: 'matched', url: '/api/subtitles/sub-small', is_forced: false, is_sdh: false, is_synced: true }] }],
      default_subtitle: 'sub-small',
    },
  };
  const { page, player } = await watching([['best', 'full_hd', true], ['small', 'hd', true]]);
  await waitUntil(() => {
    player.emit('time', { currentTime: AT, duration: LENGTH });
    return page.screen.querySelector('.player-words').textContent === 'Line from best';
  }, 'best captions');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report');
  const root = page.screen.querySelector('.player');

  // Open Quality menu, move focus to Try another one, press Enter.
  page.screen.querySelector('.player-quality').click();
  const tryBtn = () => page.screen.querySelector('.panel-try');
  while (!page.screen.querySelector('.is-focus')?.classList.contains('panel-try')) page.press('ArrowDown');
  assert.ok(tryBtn().classList.contains('is-focus'));
  page.press('Enter');

  await waitUntil(() => player.swaps().length === 1, 'swap called');
  assert.equal(player.loads().length, 1, 'no reload/load call');
  assert.equal(nameOf(player.swaps()[0]), 'small');
  assert.equal(player.swaps()[0].startTime, AT);

  // BEFORE swapped: film goes on, no dark picture, everything still belongs to 'best'!
  assert.equal(root.classList.contains('is-opening'), false, 'no dark title picture (is-opening)');
  assert.equal(document.documentElement.classList.contains('has-video'), true, 'video backdrop stays transparent');
  assert.ok(page.screen.querySelector('.panel'), 'menu stays open');
  assert.ok(page.screen.querySelector('.panel-fix-ask'), 'last row still says Not right? before swapped');
  assert.ok(!page.screen.querySelector('.panel-before'), 'no Previous before swapped');
  assert.ok(tryBtn().classList.contains('is-focus'), 'focus stays on Try another one');

  const qRows = () => page.screen.querySelectorAll('.quality');
  assert.equal(qRows()[0].getAttribute('aria-pressed'), 'true', 'old quality (Full HD) stays checked until swapped');
  assert.equal(qRows()[1].getAttribute('aria-pressed'), 'false', 'new quality (HD) not checked yet');
  assert.equal(qRows()[1].querySelector('.choice-note').textContent, 'Changing', 'new quality row says Changing');

  // Captions, tracks in Languages menu, store.playing, store.refused, store.quality, diary all still belong to 'best'!
  player.emit('time', { currentTime: AT + 2, duration: LENGTH });
  assert.equal(page.screen.querySelector('.player-words').textContent, 'Line from best', 'subtitles still belong to old version');
  assert.ok(!store.refused.has('best'), 'store.refused untouched until swapped');
  assert.equal(store.playing.size, 0, 'store.playing untouched until swapped');
  assert.equal(store.quality, null, 'store.quality untouched until swapped');
  assert.ok(!diary.entries().some((e) => e.kind === 'play' && e.file === 'small'), 'logbook has nothing for small before swapped');
  // Opening Languages menu during swap still shows old version's single audio language (1 column) and does not warm over swap!
  const warmsBeforeLang = player.warms().length;
  page.screen.querySelector('.player-languages').click();
  assert.equal(page.screen.querySelectorAll('.panel-column').length, 1, 'old version has 1 audio track (no audio column)');
  assert.equal(player.warms().length, warmsBeforeLang, 'opening menu during swap does not clobber swap with warm');
  page.screen.querySelector('.player-quality').click();

  // AT swapped: everything changes in one go!
  player.emit('swapped', { currentTime: AT + 2.1 });
  player.emit('tracks', {
    audio: [
      { id: 'a:0', index: 0, language: 'en', active: true },
      { id: 'a:1', index: 1, language: 'nl', active: false },
    ],
    subtitles: [],
  });
  player.emit('time', { currentTime: AT + 2.1, duration: 6120 });
  player.emit('state', { state: 'playing' });

  assert.equal(qRows()[0].getAttribute('aria-pressed'), 'false', 'old quality unchecked after swapped');
  assert.equal(qRows()[1].getAttribute('aria-pressed'), 'true', 'new quality checked after swapped');
  assert.ok(!qRows()[1].querySelector('.choice-note'), 'Changing note cleared');
  assert.ok(store.refused.has('best'), 'best added to store.refused at swapped');
  assert.equal(store.playing.get('movie-2004'), 'small', 'keepVideo updated at swapped');
  assert.equal(store.quality, 'HD', 'store.quality updated at swapped');
  assert.ok(diary.entries().some((e) => e.kind === 'play' && e.event === 'first_picture' && e.file === 'small'), 'logbook records small at swapped');

  // Languages menu now shows the new version's 2 audio tracks (Audio + Subtitles columns)!
  page.screen.querySelector('.player-languages').click();
  assert.equal(page.screen.querySelectorAll('.panel-column').length, 2, 'new version audio tracks visible after swapped');
  page.press('Escape');

  await waitUntil(() => {
    player.emit('time', { currentTime: AT + 3, duration: 6120 });
    return page.screen.querySelector('.player-words').textContent === 'Line from small';
  }, 'new version subtitles');

  // Subsequent pause report reports the new version's real place and duration!
  svc.state.reports.length = 0;
  player.emit('state', { state: 'paused' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause'), 'pause report after swap');
  assert.equal(svc.state.reports.find((r) => r.event === 'pause').duration_ms, 6120000);
  page.press('Escape');
});

test('3b. the words of the new version are here before it takes over, and the old ones stay until then', async () => {
  const words = (id, line) => ({
    audio: [{ index: 1, track: 0, language: 'en', is_default: true }],
    subtitles: [{ language: 'en', tracks: [{ id, origin: 'matched', url: `/api/subtitles/${id}`, is_forced: false, is_sdh: false, is_synced: true }] }],
    default_subtitle: id,
    line,
  });
  svc.state.fileMeta = { best: words('sub-best'), small: words('sub-small') };
  svc.state.extraSubtitles = {
    'sub-best': 'WEBVTT\n\n00:00:01.000 --> 00:30:00.000\nLine from best\n',
    'sub-small': 'WEBVTT\n\n00:00:01.000 --> 00:30:00.000\nLine from small\n',
  };
  const { page, player } = await watching([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  const line = () => page.screen.querySelector('.player-words').textContent;
  await waitUntil(() => { player.emit('time', { currentTime: AT, duration: LENGTH }); return line() === 'Line from best'; }, 'best captions');
  const asked = (id) => svc.state.requests.filter((r) => String(r.path ?? r.url ?? r).includes(`/api/subtitles/${id}`)).length;
  assert.equal(asked('sub-small'), 0, 'not before anybody wants another version');

  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 1, 'swap called');
  await waitUntil(() => asked('sub-small') === 1, 'words of the new version asked for');
  await waitMs(60);
  player.emit('time', { currentTime: AT + 1, duration: LENGTH });
  assert.equal(line(), 'Line from best', 'the old words stay as long as the old version is on');

  player.emit('swapped', { currentTime: AT + 1.2 });
  await flush(2);
  player.emit('time', { currentTime: AT + 1.3, duration: LENGTH });
  assert.equal(line(), 'Line from small', 'the new words are there at the first look');
  assert.equal(asked('sub-small'), 1, 'and were asked for once');
  page.press('Escape');
});

// 4. swapfailed: stays on old version, marks failed broken, tells service /choose old ---

test('4. swapfailed keeps old version playing, marks failed broken, tells service /choose old, shows failed in menu', async () => {
  const { page, player } = await watching([['best', 'full_hd', true], ['bad', 'hd', true], ['good', 'sd', true]]);
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 1, 'swap to bad');
  assert.equal(nameOf(player.swaps()[0]), 'bad');

  player.emit('swapfailed', { code: 'DECODE', message: 'cannot decode' });
  await waitUntil(() => svc.state.chooses.some((c) => c.file === 'best'), 'service told /choose best');

  assert.equal(player.loads().length, 1, 'old film never reloaded');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-opening'), false);
  assert.ok(store.broken.has('bad'), 'failed version counts as broken for this play');
  assert.ok(!store.refused.has('best'), 'old version was not refused');
  assert.equal(store.playing.size, 0, 'store.playing unchanged');
  assert.equal(store.quality, null, 'store.quality unchanged');
  const qRows = page.screen.querySelectorAll('.quality');
  assert.equal(qRows[0].getAttribute('aria-pressed'), 'true', 'still on Full HD');
  assert.equal(qRows[1].querySelector('.choice-note').textContent, 'Doesn’t work', 'menu shows failed on HD row');
  assert.ok(diary.entries().some((e) => e.kind === 'play' && e.event === 'file_failed' && e.file === 'bad'));

  // Pressing Try another one again skips 'bad' (broken) and swaps to 'good'!
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 2, 'swap to good');
  assert.equal(nameOf(player.swaps()[1]), 'good');
  page.press('Escape');
});

// 5. Pressed twice during a swap: newest wish counts ---

test('5. pressing Try another one twice (or picking another quality) during a swap lets the newest wish win', async () => {
  const { page, player } = await watching([['first', 'full_hd', true], ['second', 'full_hd', true], ['third', 'full_hd', true], ['other', 'hd', true]]);
  page.screen.querySelector('.player-quality').click();

  // First press -> second
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 1, 'first swap');
  assert.equal(nameOf(player.swaps()[0]), 'second');

  // Second press BEFORE swapped -> third!
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 2, 'second swap');
  assert.equal(nameOf(player.swaps()[1]), 'third');
  assert.ok(!store.refused.has('first'), 'still nothing refused before swapped');

  player.emit('swapped', { currentTime: AT + 3 });
  player.emit('time', { currentTime: AT + 3, duration: LENGTH });
  player.emit('state', { state: 'playing' });

  assert.equal(store.playing.get('movie-2004'), 'third', 'newest wish won');
  assert.ok(store.refused.has('first') && store.refused.has('second'), 'skipped versions marked refused at swapped');
  assert.ok(page.screen.querySelector('.panel-before'), 'Previous appears after swapped');

  // Now press Try another one (-> other), then before swapped pick Full HD -> Wait: click HD while swapping:
  page.screen.querySelector('.panel-before').click(); // back to second
  await waitUntil(() => player.swaps().length === 3, 'swap to second');
  assert.equal(nameOf(player.swaps()[2]), 'second');
  // Before swapped, pick HD row ('other')!
  page.screen.querySelectorAll('.quality')[1].click();
  await waitUntil(() => player.swaps().length === 4, 'swap to HD');
  assert.equal(nameOf(player.swaps()[3]), 'other');
  player.emit('swapped', { currentTime: AT + 5 });
  assert.equal(store.playing.get('movie-2004'), 'other');
  assert.equal(store.quality, 'HD');
  page.press('Escape');
});

// 6. Pause and skip in between during a swap ---

test('6. pausing and skipping during a swap works; new version takes over paused and at the new place', async () => {
  const { page, player } = await watching([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report');

  // Open menu and start swap -> close menu -> skip +30 s -> pause!
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 1, 'swap started');
  page.press('Escape'); // close menu during swap (focus lands on Quality button)
  page.press('ArrowUp'); // return to timeline

  page.press('ArrowRight', 'ArrowRight', 'ArrowRight'); // skip +30 s during swap
  assert.equal(player.seeks().at(-1), AT + 30, 'skip reached player during swap');

  svc.state.reports.length = 0;
  page.press('Enter'); // pause during swap
  assert.ok(player.calls.some((c) => c.method === 'pause'), 'pause reached player during swap');
  player.emit('state', { state: 'paused' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause'), 'pause reported for old version');
  assert.equal(svc.state.reports.length, 1);

  // New version takes over at new place (AT + 30) and PAUSED!
  player.emit('swapped', { currentTime: AT + 30 });
  player.emit('time', { currentTime: AT + 30, duration: LENGTH });
  player.emit('state', { state: 'paused' });
  await waitMs(30);

  assert.equal(store.playing.get('movie-2004'), 'small');
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play', 'still paused after swap');
  assert.equal(svc.state.reports.length, 1, 'no spurious pause report for new version that took over paused');
  page.press('Escape');

  // Also test skipping while /reject HTTP is STILL in flight: swap gets the NEW place!
  startAnew();
  svc.state.rejectDelayMs = 80;
  const second = await watching([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  second.page.screen.querySelector('.player-quality').click();
  second.page.screen.querySelector('.panel-try').click();
  second.page.press('Escape');
  second.page.press('ArrowUp');
  second.page.press('ArrowRight'); // skip to AT + 10 before /reject returns!
  await waitUntil(() => second.player.swaps().length === 1, 'swap after slow reject');
  assert.equal(second.player.swaps()[0].startTime, AT + 10, 'swap starts at the new skipped place');
  second.page.press('Escape');
});

// 7. Leaving in between during a swap ---

test('7. leaving during a swap stops cleanly, reports old version only, and ignores late responses/events', async () => {
  const { page, player } = await watching([['best', 'full_hd', true], ['small', 'full_hd', true]]);
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'start report');

  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.swaps().length === 1, 'swap in flight');

  svc.state.reports.length = 0;
  page.press('Escape'); // close panel
  page.press('Escape'); // leave player!

  assert.ok(!page.screen.querySelector('.player'), 'player left');
  assert.ok(player.calls.some((c) => c.method === 'stop'), 'player stopped');
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'stop'), 'stop report sent');
  assert.equal(svc.state.reports.find((r) => r.event === 'stop').position_ms, AT * 1000);
  const ended = diary.entries().find((e) => e.kind === 'play' && e.event === 'ended');
  assert.equal(ended?.file, 'best', 'logbook ended records the old version that actually played');
  assert.ok(!store.refused.has('best'));
  assert.equal(store.playing.size, 0);
  assert.equal(store.quality, null);

  // Stray swapped event after leaving does nothing and never throws!
  assert.doesNotThrow(() => player.emit('swapped', { currentTime: AT }));
  assert.equal(store.playing.size, 0);
});

// 8. Film that stands still takes the warm one via swap without is-opening; fetching stays as today ---

test('8. a film that stands still takes the warm one via swap without is-opening, and fetching works as today', async (t) => {
  const { page, player } = await openBeforePlaying([['best', 'full_hd', true], ['small', 'hd', true], ['far', '4k', false]], { view: 'phone' });

  freeze(t);
  goesOn(player);
  await seconds(t, 8);
  await askedNext(1);
  assert.equal(svc.state.nextCalls.length, 1);
  assert.equal(svc.state.nextCalls[0].file, 'small');

  // Open menu -> warm 'small', close menu, stall within 20 s while warm!
  page.screen.querySelector('.player-quality').click();
  assert.equal(nameOf(player.warms()[0]), 'small', 'small is warm');
  page.press('Escape');

  player.state.filled = AT + 1;
  player.emit('state', { state: 'buffering' });
  await seconds(t, 9);
  assert.equal(player.swaps().length, 0, '10 s patience unchanged');
  await seconds(t, 2);
  t.mock.timers.reset();

  await waitUntil(() => player.swaps().length === 1, 'auto-swap after stall');
  assert.equal(player.loads().length, 1, 'did not use load/openStream');
  assert.equal(nameOf(player.swaps()[0]), 'small', 'takes the warm version');
  assert.equal(player.swaps()[0].url, player.warms()[0].url, 'exact warm URL');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-opening'), false, 'no dark title picture on stall swap');
  assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once]), [['best', true]]);

  player.emit('swapped', { currentTime: AT });
  player.emit('time', { currentTime: AT, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  assert.equal(store.broken.size, 0, 'stalled file was not marked permanently broken');

  // Now verify "Try another one" pressed manually while the film stands still sends once: true + uses swap without is-opening:
  page.press('Escape');

  startAnew();
  const stillManual = await watching([['best', 'full_hd', true], ['small', 'hd', true]], { view: 'phone' });
  stillManual.player.emit('state', { state: 'buffering' });
  stillManual.page.screen.querySelector('.player-quality').click();
  stillManual.page.screen.querySelector('.panel-try').click();
  await waitUntil(() => stillManual.player.swaps().length === 1, 'manual swap while standing still');
  assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once]), [['best', true]], 'manual press while still sends once: true');
  assert.equal(stillManual.page.screen.querySelector('.player').classList.contains('is-opening'), false, 'no is-opening on manual press while still');
  stillManual.page.press('Escape');

  // Now verify fetching works as today when user manually refuses ready versions until only download ('far') is left:
  startAnew();
  const fetchCase = await watching([['best', 'full_hd', true], ['far', 'full_hd', false]], { view: 'phone' });
  fetchCase.page.screen.querySelector('.player-quality').click();
  fetchCase.page.screen.querySelector('.panel-try').click();
  await waitUntil(() => fetchCase.page.screen.querySelector('.wait-fetch'), 'enters fetching screen');
  assert.ok(fetchCase.player.calls.some((c) => c.method === 'stop'));
  fetchCase.page.press('Escape');
});

test('8b. broken film falls back via swap without is-opening, and auto-swap swapfailed continues to the next ready version', async () => {
  const { page, player } = await watching([['best', 'full_hd', true], ['bad', 'hd', true], ['third', 'sd', true]], { view: 'phone' });
  // First error retries same file; second error at same spot switches via swap to 'bad' without is-opening!
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.loads().length === 2, 'same file retry');
  goesOn(player, AT + 1);
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.swaps().length === 1, 'auto-swap to bad');
  assert.equal(nameOf(player.swaps()[0]), 'bad');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-opening'), false, 'no dark title picture on broken auto-swap');

  // 'bad' fails swap -> continues automatically to 'third' via swap!
  player.emit('swapfailed', { code: 'DECODE', message: 'bad file' });
  await waitUntil(() => player.swaps().length === 2, 'auto-swap continues to third');
  assert.equal(nameOf(player.swaps()[1]), 'third');
  assert.ok(store.broken.has('bad'), 'failed swap candidate marked broken');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-opening'), false);
  player.emit('swapped', { currentTime: AT + 1 });
  player.emit('time', { currentTime: AT + 1, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  page.press('Escape');
});

// 9. Older app (canSwap missing) and Android / Tizen adapters in couch-player.js ---

test('9. older app without canSwap works as today with fast prepared /next, Android forwards swap, Tizen has no canSwap', async (t) => {
  svc.state.rejectDelayMs = 400; // would be slow unless prepared by /next!
  const oldPlayer = createSwapPlayer({ withSwap: false });
  const { page } = await openBeforePlaying([['best', 'full_hd', true], ['small', 'full_hd', true]], { player: oldPlayer });

  freeze(t);
  goesOn(oldPlayer);
  await seconds(t, 8);
  t.mock.timers.reset();
  assert.equal(svc.state.nextCalls.length, 1, 'older app still prepares /next');

  page.screen.querySelector('.player-quality').click();
  const t0 = Date.now();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => oldPlayer.loads().length === 2, 'older app uses load()');
  assert.ok(Date.now() - t0 < 300, 'prepared /next made /reject answer fast');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-opening'), true, 'older app keeps today is-opening');
  assert.equal(nameOf(oldPlayer.loads()[1]), 'small');
  page.press('Escape');

  // Verify couch-player.js Android & Tizen adapters directly.
  const src = readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8');
  const rootOld = { CouchAndroid: { load() {}, play() {}, pause() {}, stop() {} } };
  new Function('window', src)(rootOld);
  const oldAndroid = rootOld.CouchBridge.connect();
  assert.equal(oldAndroid.canSwap(), false, 'old Android without warm/swap -> canSwap is false');

  const nativeCalls = [];
  const rootNew = {
    CouchAndroid: {
      canSwap: () => true,
      load: (j) => nativeCalls.push(['load', JSON.parse(j)]),
      warm: (j) => nativeCalls.push(['warm', j ? JSON.parse(j) : null]),
      swap: (j) => nativeCalls.push(['swap', JSON.parse(j)]),
      play() {}, pause() {}, stop() {},
    },
  };
  new Function('window', src)(rootNew);
  const newAndroid = rootNew.CouchBridge.connect();
  assert.equal(newAndroid.canSwap(), true);
  newAndroid.load({ url: 'https://cdn.example/a.mp4' });
  rootNew.__couchPlayerDispatch('state', { state: 'playing' });
  newAndroid.warm({ url: 'https://cdn.example/b.mp4', startTime: 42 });
  newAndroid.warm(null);
  newAndroid.swap({ url: 'https://cdn.example/b.mp4', startTime: 45 });
  assert.equal(newAndroid.getState().state, 'playing', 'Android swap does not reset state to loading');
  const seenEvents = [];
  newAndroid.on('swapped', (p) => seenEvents.push(['swapped', p]));
  rootNew.__couchPlayerDispatch('swapped', { currentTime: 45.2 });
  assert.deepEqual(seenEvents, [['swapped', { currentTime: 45.2 }]]);
  assert.equal(newAndroid.getState().currentTime, 45.2);
  assert.deepEqual(nativeCalls.map(([m]) => m), ['load', 'warm', 'warm', 'swap']);
  assert.equal(nativeCalls[2][1], null);

  // Tizen host has no canSwap.
  const tizenHost = { platform: 'tizen', load() {}, play() {}, pause() {}, stop() {}, on() { return () => {}; } };
  const rootTizen = { CouchTizenHost: tizenHost };
  new Function('window', src)(rootTizen);
  const connectedTizen = rootTizen.CouchBridge.connect();
  assert.equal(connectedTizen, tizenHost);
  assert.equal('canSwap' in connectedTizen, false, 'Samsung Tizen part has no canSwap');
});

// 10. Web HTML5 player (couch-player.js) with two pretend <video> elements ---

function makePretendVideo(label) {
  const listeners = new Map();
  let _currentTime = 0;
  let _src = '';
  const el = {
    label,
    tagName: 'VIDEO',
    style: {},
    attributes: {},
    parentNode: null,
    nextSibling: null,
    paused: true,
    ended: false,
    muted: false,
    volume: 1,
    duration: 3600,
    readyState: 0,
    seeking: false,
    preload: '',
    error: null,
    audioTracks: [],
    textTracks: [],
    bufferedRanges: [],
    loadCount: 0,
    playCount: 0,
    pauseCount: 0,
    playPromise: null,
    get buffered() {
      const r = this.bufferedRanges;
      return { length: r.length, start: (i) => r[i][0], end: (i) => r[i][1] };
    },
    get currentTime() { return _currentTime; },
    set currentTime(v) { _currentTime = v; },
    get src() { return _src; },
    set src(v) { _src = v; },
    setAttribute(k, v) { this.attributes[k] = String(v); },
    removeAttribute(k) { delete this.attributes[k]; if (k === 'src') _src = ''; },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    fire(type) {
      for (const fn of [...(listeners.get(type) ?? [])]) fn();
    },
    load() { this.loadCount += 1; },
    play() {
      this.playCount += 1;
      this.paused = false;
      if (this.playPromise) return this.playPromise;
      return Promise.resolve();
    },
    pause() { this.pauseCount += 1; this.paused = true; },
    canPlayType: () => '',
  };
  return el;
}

function makeContainer() {
  const box = {
    children: [],
    append(child) {
      child.parentNode = box;
      box.children.push(child);
      syncSiblings();
    },
    insertBefore(child, ref) {
      const existing = box.children.indexOf(child);
      if (existing >= 0) box.children.splice(existing, 1);
      child.parentNode = box;
      const idx = box.children.indexOf(ref);
      if (idx >= 0) box.children.splice(idx, 0, child);
      else box.children.push(child);
      syncSiblings();
    },
    removeChild(child) {
      const idx = box.children.indexOf(child);
      if (idx >= 0) box.children.splice(idx, 1);
      child.parentNode = null;
      child.nextSibling = null;
      syncSiblings();
    },
  };
  function syncSiblings() {
    for (let i = 0; i < box.children.length; i += 1) {
      box.children[i].nextSibling = box.children[i + 1] ?? null;
    }
  }
  return box;
}

test('web player: a live channel that turns out to be a short finished clip ends at once; a real one and a short film play', () => {
  const src = readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8');
  const root = { document: { createElement: () => makePretendVideo('spare') }, navigator: { userAgent: 'Mozilla/5.0 Chrome/140.0.0.0 Safari/537.36' } };
  new Function('window', src)(root);
  const video = makePretendVideo('main');
  const player = root.CouchBridge.createHtml5Player(video);
  const heard = [];
  for (const name of ['state', 'ended']) player.on(name, (p) => heard.push(name === 'state' ? p.state : name));
  const opens = (source, duration) => {
    heard.length = 0;
    player.load({ autoplay: true, ...source });
    video.duration = duration;
    video.fire('loadedmetadata');
    return heard.join(' ');
  };
  assert.equal(opens({ url: 'https://live.example/empty.m3u8', isLive: true }, 15), 'loading ended ended');
  assert.equal(opens({ url: 'https://live.example/real.m3u8', isLive: true }, Infinity), 'loading ready');
  assert.equal(opens({ url: 'https://live.example/odd.m3u8', isLive: true }, NaN), 'loading ready');
  assert.equal(opens({ url: 'https://cdn.example/short.mp4' }, 15), 'loading ready');
});

test('10. web HTML5 player with two pretend <video>s: warm, swap, muted under first, skip/pause, Media Session, swapfailed, iPhone false', async (t) => {
  const src = readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8');

  // iPhone: canSwap() is false!
  const iphoneRoot = {
    document: { createElement: () => makePretendVideo('ios') },
    navigator: { userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Safari/604.1' },
  };
  new Function('window', src)(iphoneRoot);
  const iphonePlayer = iphoneRoot.CouchBridge.createHtml5Player(makePretendVideo('ios1'));
  assert.equal(iphonePlayer.canSwap(), false, 'iPhone refuses a second video -> canSwap is false');

  // Desktop browser with two pretend <video>s and Media Session!
  const v1 = makePretendVideo('v1');
  const v2 = makePretendVideo('v2');
  const created = [];
  const box = makeContainer();
  box.append(v1);

  const handlers = {};
  const mediaSession = {
    metadata: null,
    playbackState: 'none',
    setActionHandler(name, fn) { handlers[name] = fn; },
  };
  const root = {
    document: {
      createElement(tag) {
        if (tag === 'video') { created.push(v2); return v2; }
        return { addEventListener() {} };
      },
    },
    navigator: { userAgent: 'Mozilla/5.0 Chrome/120.0.0.0 Safari/537.36', mediaSession },
    MediaMetadata: class { constructor(w) { Object.assign(this, w); } },
  };
  new Function('window', src)(root);
  const player = root.CouchBridge.createHtml5Player(v1);
  assert.equal(player.canSwap(), true);
  assert.equal(player.element, v1);

  const events = [];
  for (const ev of ['state', 'time', 'tracks', 'swapped', 'swapfailed', 'key', 'error']) {
    player.on(ev, (p) => events.push([ev, p]));
  }

  // Start film on v1 with volume 0.65.
  player.setVolume(0.65);
  player.load({ url: 'https://cdn.example/v1.mp4', startTime: 100, title: 'Salt and Cedar', picture: 'https://couch.example/a.jpg' });
  v1.readyState = 4;
  v1.fire('loadedmetadata');
  v1.fire('playing');
  v1.currentTime = 100;
  v1.fire('timeupdate');
  assert.equal(box.children.length, 1);
  assert.equal(box.children[0], v1);
  assert.equal(mediaSession.metadata.title, 'Salt and Cedar');

  // warm(v2): tucked BEFORE (under) v1, muted, emits NO events!
  events.length = 0;
  player.warm({ url: 'https://cdn.example/v2.mp4', startTime: 100 });
  assert.equal(created.length, 1);
  assert.equal(box.children.length, 2);
  assert.equal(box.children[0], v2, 'second video lies under the first one');
  assert.equal(box.children[1], v1);
  assert.equal(v2.muted, true, 'warmed video is muted');
  assert.equal(v2.loadCount, 1);
  v2.readyState = 4;
  v2.bufferedRanges = [[95, 130]];
  v2.fire('loadedmetadata');
  v2.fire('canplay');
  assert.equal(v2.currentTime, 100);
  // Same URL at already-buffered second keeps currentTime; unbuffered second moves it!
  player.warm({ url: 'https://cdn.example/v2.mp4', startTime: 110 });
  assert.equal(v2.currentTime, 100, 'already buffered second does not seek');
  player.warm({ url: 'https://cdn.example/v2.mp4', startTime: 200 });
  assert.equal(v2.currentTime, 200, 'unbuffered second moves warm video');
  // Another URL lets the first warmed one go (one at a time).
  const loadsBeforeOtherWarm = v2.loadCount;
  player.warm({ url: 'https://cdn.example/v2-alt.mp4', startTime: 200 });
  assert.equal(v2.src, 'https://cdn.example/v2-alt.mp4', 'another warm URL replaces the first');
  assert.equal(v2.loadCount, loadsBeforeOtherWarm + 1);
  assert.deepEqual(events, [], 'warm emits zero events');

  // warm(null): releases v2 cleanly and returns container to 1 <video>!
  player.warm(null);
  assert.equal(box.children.length, 1);
  assert.equal(box.children[0], v1);
  assert.equal(v2.src, '');
  assert.deepEqual(events, [], 'warm(null) emits zero events');

  // warm again, then swap to same URL (reuses without reloading!), skip during swap to 240!
  const loadsBeforeWarm = v2.loadCount;
  player.warm({ url: 'https://cdn.example/v2.mp4', startTime: 102 });
  assert.equal(v2.loadCount, loadsBeforeWarm + 1);
  v2.readyState = 1;
  v2.bufferedRanges = [];
  v2.fire('loadedmetadata');

  events.length = 0;
  player.swap({ url: 'https://cdn.example/v2.mp4', startTime: 102, title: 'Salt and Cedar', picture: 'https://couch.example/a.jpg' });
  assert.equal(v2.loadCount, loadsBeforeWarm + 1, 'swap reuses warm video without reloading');
  assert.equal(v2.muted, true, 'stays muted until takeover');
  assert.equal(v1.paused, false, 'old video keeps playing');

  // Skip to 240 during swap: both v1 and v2 move to 240!
  player.seek(240);
  assert.equal(v1.currentTime, 240);
  assert.equal(v2.currentTime, 240);
  assert.ok(!events.some(([ev]) => ev === 'swapped'), 'not swapped until v2 has enough data');

  // v2 becomes ready at 240 -> atomic takeover!
  events.length = 0;
  v2.audioTracks = [{ id: 'a0', language: 'en', enabled: true }];
  v2.readyState = 4;
  v2.bufferedRanges = [[235, 270]];
  v2.fire('seeked');
  v2.fire('canplay');
  await flush();

  // Exact event order: swapped -> tracks -> time -> state!
  assert.deepEqual(events.map(([ev]) => ev), ['swapped', 'tracks', 'time', 'state']);
  assert.equal(events[0][1].currentTime, 240);
  assert.equal(events[3][1].state, 'playing');
  assert.equal(player.element, v2, 'player.element is now v2');
  assert.equal(box.children.length, 1, 'container keeps seeing one <video>');
  assert.equal(box.children[0], v2);
  assert.equal(v2.muted, false, 'new video unmuted on takeover');
  assert.equal(v2.volume, 0.65, 'same volume preserved');
  assert.equal(v1.paused, true, 'old video paused');
  assert.equal(v1.muted, true, 'old video muted');
  assert.equal(v1.src, '', 'old video cleared');

  // Media Session & media keys keep working AFTER swap (on v2)!
  assert.equal(mediaSession.metadata.title, 'Salt and Cedar');
  events.length = 0;
  handlers.pause();
  assert.equal(v2.paused, true, 'Media Session pause controls new video');
  v2.fire('pause');
  handlers.play();
  assert.equal(v2.paused, false, 'Media Session play controls new video');
  v2.fire('playing');
  handlers.seekforward();
  assert.ok(events.some(([ev, p]) => ev === 'key' && p.action === 'fastForward'), 'seekforward media key still works');

  // Pause during swap -> v1 (recycled as spare!) takes over PAUSED!
  events.length = 0;
  v2.currentTime = 300;
  player.swap({ url: 'https://cdn.example/v3.mp4', startTime: 300 });
  player.pause();
  v2.fire('pause');
  const v1PlayBefore = v1.playCount;
  v1.readyState = 4;
  v1.bufferedRanges = [[295, 330]];
  v1.fire('loadedmetadata');
  v1.fire('canplay');
  await flush();
  assert.equal(player.element, v1, 'recycled spare became active video');
  assert.equal(v1.playCount, v1PlayBefore, 'paused swap does not call play()');
  assert.equal(events.find(([ev]) => ev === 'swapped')?.[1].currentTime, 300);
  assert.equal(events.at(-1)[0], 'state');
  assert.equal(events.at(-1)[1].state, 'paused');

  // swapfailed on error & 20 s timeout -> old video untouched!
  events.length = 0;
  v1.play();
  v1.fire('playing');
  player.swap({ url: 'https://cdn.example/bad.mp4', startTime: 300 });
  v2.error = { code: 3, message: 'decode err' };
  v2.fire('error');
  assert.ok(events.some(([ev, p]) => ev === 'swapfailed' && p.code === '3'));
  assert.equal(player.element, v1, 'old video stays active after swapfailed');
  assert.equal(v1.paused, false);
  assert.equal(box.children.length, 1);

  events.length = 0;
  freeze(t);
  player.swap({ url: 'https://cdn.example/slow.mp4', startTime: 300 });
  t.mock.timers.tick(19999);
  assert.ok(!events.some(([ev]) => ev === 'swapfailed'));
  t.mock.timers.tick(1);
  assert.ok(events.some(([ev, p]) => ev === 'swapfailed' && p.code === 'SWAP_TIMEOUT'));
  assert.equal(player.element, v1);
  t.mock.timers.reset();

  // Second swap before first finishes: first gives no event; load of warm reuses loaded video!
  events.length = 0;
  player.swap({ url: 'https://cdn.example/one.mp4', startTime: 300 });
  player.swap({ url: 'https://cdn.example/two.mp4', startTime: 300 });
  assert.equal(v2.src, 'https://cdn.example/two.mp4');
  assert.ok(!events.some(([ev]) => ev === 'swapfailed' || ev === 'swapped'));
  player.stop();
  assert.ok(!events.some(([ev]) => ev === 'swapfailed' || ev === 'swapped'), 'stop cancels swap with no swap event');

  // load() of warm URL reuses warm video without calling load() again!
  v1.fire('loadedmetadata');
  player.warm({ url: 'https://cdn.example/warm-load.mp4', startTime: 50 });
  v2.readyState = 4;
  v2.fire('loadedmetadata');
  const loadsOfWarm = v2.loadCount;
  player.load({ url: 'https://cdn.example/warm-load.mp4', startTime: 50 });
  assert.equal(player.element, v2, 'load promoted warm video');
  assert.equal(v2.loadCount, loadsOfWarm, 'reused already-loaded warm video without reloading');
});
