// Going straight to the saved place, and what a slow start or a broken connection may and may not do to a file.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 25) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(fn, what = 'condition', timeoutMs = 4000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}
const turns = async (fn, times = 400) => { for (let i = 0; i < times && !fn(); i++) await new Promise((r) => { setImmediate(r); }); };

// A player that does nothing by itself: every test says what it tells the page.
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
    load(source) { calls.push({ method: 'load', source }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    play() {}, pause() {}, stop() { state.state = 'idle'; },
    setAudioTrack() {}, setSubtitleTrack() {}, setExternalSubtitle() {}, setVolume() {}, setMuted() {},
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
const CAN = ['watched', 'history', 'shown', 'dislike', 'diary'];

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.can = [...CAN, 'reject_once'];
  svc.state.firstFileMode = 'ok';
});

// The film "movie-2003" (1 h 50) was left at 62 %.
async function openFilm({ path = '/play/movie-2003' } = {}) {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#${path}`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?resume=${run++}`);
  await waitUntil(() => player.loads().length === 1, 'the first file');
  return { page, player };
}

const LENGTH = 6700; // this file is a bit longer than the film says it is
const PLACE = 0.62 * LENGTH;
const starts = () => svc.state.reports.filter((r) => r.event === 'start');

test('a started film opens at its saved place: the player gets the part, the size and the length, and is not sent there again', async () => {
  svc.state.chosenBytes = 7_700_000_000;
  const { player } = await openFilm();
  const [source] = player.loads();
  assert.equal(source.startPart, 0.62, 'the place as a part of the film');
  assert.equal(source.bytes, 7_700_000_000);
  assert.ok(source.seconds > 0);

  player.emit('time', { currentTime: PLACE + 0.4, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  await waitUntil(() => starts().length === 1, 'the report that it started');
  assert.deepEqual(player.seeks(), [], 'no second jump');
  assert.ok(Math.abs(starts()[0].position_ms / 1000 - PLACE) < 1, `started at ${starts()[0].position_ms}`);
});

test('a player that starts at the beginning is still sent to the saved place, once', async () => {
  const { player } = await openFilm();
  player.emit('time', { currentTime: 0, duration: LENGTH });
  player.emit('time', { currentTime: PLACE + 0.2, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  assert.equal(player.seeks().length, 1);
  assert.ok(Math.abs(player.seeks()[0] - PLACE) < 0.01);
});

test('the service never hears "at the beginning" while the saved place is not settled', async () => {
  // Playing is told first, together with the length.
  const first = await openFilm();
  Object.assign(first.player.state, { currentTime: 0, duration: LENGTH });
  first.player.emit('state', { state: 'playing' });
  await waitUntil(() => starts().length === 1, 'the report that it started');
  assert.ok(Math.abs(starts()[0].position_ms / 1000 - PLACE) < 1, `started at ${starts()[0].position_ms}`);
  assert.equal(first.player.seeks().length, 1);
  first.page.press('Escape');

  // Playing is told first and nobody knows the length yet: the part is right all the same.
  svc.state.reports.length = 0;
  const second = await openFilm();
  second.player.emit('state', { state: 'playing' });
  await waitUntil(() => starts().length === 1, 'the report that it started');
  const [start] = starts();
  assert.ok(Math.abs(start.position_ms / start.duration_ms - 0.62) < 0.001, `${start.position_ms} of ${start.duration_ms}`);
});

test('a broken connection asks for the same file again first, then for another one, and crosses nothing off for good', async () => {
  const { player } = await openFilm();
  const [first] = player.loads();
  player.emit('time', { currentTime: PLACE, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  player.emit('time', { currentTime: PLACE + 30, duration: LENGTH });

  player.emit('error', { code: 'ERROR_CODE_IO_NETWORK_CONNECTION_FAILED' });
  await waitUntil(() => player.loads().length === 2, 'the same file again');
  const [, again] = player.loads();
  assert.equal(again.url, first.url, 'the same file');
  assert.ok(Math.abs(again.startTime - (PLACE + 30)) < 1, 'at the same place');
  assert.equal(again.startPart, undefined, 'the place in seconds is known by now');
  assert.equal(svc.state.rejects.length, 0);

  player.emit('error', { code: 'ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT' });
  await waitUntil(() => player.loads().length === 3, 'another file');
  assert.notEqual(player.loads()[2].url, first.url);
  assert.ok(Math.abs(player.loads()[2].startTime - (PLACE + 30)) < 1, 'still at the same place');
  assert.equal(svc.state.rejects.length, 1);
  assert.equal(svc.state.rejects[0].once, true, 'left out of this play only');
  assert.equal(store.broken.size, 0);
});

test('a second file is asked for only once when a player reports the same trouble twice', async () => {
  svc.state.rejectDelayMs = 60;
  const { player } = await openFilm();
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.loads().length === 2, 'the next file');
  await waitMs(120);
  assert.equal(svc.state.rejects.length, 1);
  assert.equal(player.loads().length, 2);
});

test('a file that is wrong itself is crossed off for good', async () => {
  const { player } = await openFilm();
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.loads().length === 2, 'the next file');
  assert.equal(svc.state.rejects.length, 1);
  assert.equal('once' in svc.state.rejects[0], false);
  assert.equal(store.broken.size, 1);
});

test('an older service is never sent a word it does not know', async () => {
  svc.state.can = [...CAN];
  const { player } = await openFilm();
  player.emit('error', { code: '2' });
  await waitUntil(() => player.loads().length === 2, 'the same file again');
  player.emit('error', { code: '2' });
  await waitUntil(() => player.loads().length === 3, 'another file');
  assert.equal(svc.state.rejects.length, 1);
  assert.equal('once' in svc.state.rejects[0], false);
});

test('a file that is open and only has to fill up gets 20 seconds more, and is then left out of this play only', async (t) => {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/title/movie-2003`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  store.broken.clear();
  await import(`../site/js/main.js?resume=${run++}`);
  await waitUntil(() => page.screen.querySelector('.btn-main'), 'the title page');

  t.mock.timers.enable({ apis: ['setTimeout'] });
  page.press('Enter');
  await turns(() => player.loads().length === 1);
  assert.equal(player.loads().length, 1);
  player.emit('tracks', { audio: [{ id: '1', language: 'en' }], subtitles: [] }); // the file is open

  t.mock.timers.tick(15000);
  await turns(() => player.loads().length > 1, 60);
  assert.equal(player.loads().length, 1, 'still waiting after 15 seconds');
  t.mock.timers.tick(19999);
  await turns(() => player.loads().length > 1, 60);
  assert.equal(player.loads().length, 1, 'still waiting just before 35 seconds');
  t.mock.timers.tick(1);
  await turns(() => player.loads().length === 2);
  assert.equal(player.loads().length, 2, 'then the next one');
  assert.equal(svc.state.rejects[0].once, true);
  assert.equal(store.broken.size, 0);
  t.mock.timers.reset();
  page.press('Escape');
});

test('a slow file that starts while another one is being asked for stays', async (t) => {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/title/movie-2003`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  store.broken.clear();
  await import(`../site/js/main.js?resume=${run++}`);
  await waitUntil(() => page.screen.querySelector('.btn-main'), 'the title page');

  t.mock.timers.enable({ apis: ['setTimeout'] });
  page.press('Enter');
  await turns(() => player.loads().length === 1);
  t.mock.timers.tick(15000); // nothing at all from this one
  await turns(() => svc.state.requests.some((r) => String(r.path ?? r.url ?? r).includes('/reject')), 5);
  player.emit('time', { currentTime: PLACE, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  t.mock.timers.reset();
  await waitUntil(() => svc.state.rejects.length === 1, 'the question for another file');
  await waitMs(80);
  assert.equal(player.loads().length, 1, 'the film that plays is left alone');
  assert.equal(page.screen.querySelector('.player-error'), null);
  page.press('Escape');
});

// Coming back to an app that was closed in the middle of a film ------------------

const HOUR = 3600 * 1000;
const player2003 = (snap) => ({ route: { name: 'play', id: 'movie-2003' }, snap: { view: 'tv', player: snap } });

// What this device wrote down before it was closed, and then the first person is chosen again.
async function comeBack(layer) {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  page.stored.set('couch-session', JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }, layer], titleId: 'movie-2003', at: Date.now() - HOUR }));
  store.broken.clear();
  await import(`../site/js/main.js?resume=${run++}`);
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2, 'who is watching');
  page.press('Enter');
  await waitUntil(() => player.loads().length === 1, 'the film');
  return { page, player };
}

test('after a power cut the film goes on where the service says, not where this device once began', async () => {
  for (const snap of [{ at: 0, paused: false, stopped: false }, { at: 0, t: Date.now() - 9 * HOUR }, { at: 1200, t: Date.now() - 9 * HOUR }, { at: null, t: Date.now() - 9 * HOUR }]) {
    const { page, player } = await comeBack(player2003(snap));
    assert.equal(player.loads()[0].startPart, 0.62, JSON.stringify(snap));
    page.press('Escape');
  }
});

test('without an answer from the service it is the place this device wrote down, also past three quarters of an hour', async () => {
  svc.state.titleError.set('movie-2003', { status: 500, error: 'broken' });
  const { page, player } = await comeBack(player2003({ at: 5000, t: Date.now() - 9 * HOUR }));
  assert.equal(player.loads()[0].startPart, undefined);
  assert.equal(player.loads()[0].startTime, 5000);
  svc.state.titleError.clear();
  page.press('Escape');
});

test('a player that is only drawn again goes on where it was', async () => {
  const { page, player } = await comeBack(player2003({ at: 5000, t: Date.now() - 5000 }));
  assert.equal(player.loads()[0].startPart, undefined);
  assert.equal(player.loads()[0].startTime, 5000);
  page.press('Escape');
});

test('the saved place of one episode is not used for another', async () => {
  const layer = { route: { name: 'play', id: 'series-2002', s: 1, e: 1 }, snap: { view: 'tv', player: { at: 700, t: Date.now() - 9 * HOUR } } };
  const { page, player } = await comeBack(layer);
  assert.equal(player.loads()[0].startPart, undefined, 'the service only knows a place in episode 2');
  assert.equal(player.loads()[0].startTime, 700);
  page.press('Escape');
});

test('what a player writes down while the saved place is not settled is not mistaken for the beginning', async () => {
  const { page, player } = await openFilm();
  const kept = () => JSON.parse(page.stored.get('couch-session')).stack.at(-1).snap.player;
  assert.equal(kept().at, null);
  player.emit('time', { currentTime: PLACE, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  page.window.fire('pagehide');
  assert.ok(Math.abs(kept().at - PLACE) < 1);
  assert.ok(Date.now() - kept().t < 5000);
});

test('the player in a browser goes to the part as soon as it knows the length', () => {
  const listeners = {};
  const video = {
    currentTime: 0, duration: NaN, textTracks: [], paused: true,
    addEventListener: (name, fn) => { (listeners[name] ??= []).push(fn); },
    load() {}, pause() {}, play: () => Promise.resolve(), removeAttribute() {}, canPlayType: () => '',
  };
  const root = {};
  new Function('window', readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8'))(root);
  const player = root.CouchBridge.createHtml5Player(video);
  const opened = (source, duration) => {
    video.currentTime = 0;
    player.load({ url: 'https://cdn.example/a.mp4', ...source });
    video.duration = duration;
    for (const fn of listeners.loadedmetadata) fn();
    return video.currentTime;
  };
  assert.equal(opened({ startTime: 10, startPart: 0.5 }, 200), 100, 'the part wins');
  assert.equal(opened({ startTime: 10 }, 200), 10, 'seconds work as before');
  assert.equal(opened({ startTime: 10, startPart: 0.5 }, Infinity), 10, 'something without an end has no parts');
  assert.equal(opened({}, 200), 0, 'and nothing is remembered from the time before');
});

// The page of a title, with what this device kept of it from the last time.
async function openTitle(view, id, stored = []) {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora&lang=en#/title/${id}`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const [k, v] of stored) page.stored.set(k, v);
  store.clearProfiles();
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?resume=${run++}`);
  return { page, player };
}
const playWord = (page) => page.screen.querySelector('.btn-main')?.textContent ?? null;
const titleAsks = (id) => svc.state.requests.filter((r) => r.path === `/api/title/${id}`).length;
const letGo = async (id) => {
  const res = await fetch(`${svc.origin}/api/continue/${id}?profile=maple-nora`, { method: 'DELETE', headers: { authorization: `Bearer ${svc.issueToken('maple')}` } });
  assert.ok(res.ok, 'the service lets go of the place');
};

for (const view of ['phone', 'desktop', 'tv']) {
  test(`a film that was finished on another device is not half watched any more once the service has said so (${view})`, async () => {
    svc.state.can.push('unwatch');
    const before = await openTitle(view, 'movie-2003');
    await waitUntil(() => playWord(before.page) === 'Resume' && titleAsks('movie-2003') > 0, 'the page of a film that was left at 62 %');
    await waitUntil(() => [...before.page.stored.keys()].some((k) => k.includes(':title:') && k.endsWith('movie-2003')), 'this device keeps what the page said');

    await letGo('movie-2003');
    const asked = titleAsks('movie-2003');
    const later = await openTitle(view, 'movie-2003', [...before.page.stored.entries()]);
    assert.equal(playWord(later.page), 'Resume', 'at first what this device still knew');
    await waitUntil(() => titleAsks('movie-2003') > asked && playWord(later.page) === 'Play', 'the button without a place');
    assert.doesNotMatch(later.page.screen.textContent, /min left/, 'and no time left');
    assert.doesNotMatch(later.page.screen.textContent, /Remove from Continue watching/, 'and nothing to take away');
    assert.equal(store.progress('movie-2003'), undefined);
  });

  test(`what was just watched here stays, also while the service does not know it yet (${view})`, async () => {
    const { page, player } = await openTitle(view, 'movie-2001');
    await waitUntil(() => playWord(page) === 'Play' && titleAsks('movie-2001') > 0, 'a film nobody began');
    page.screen.querySelector('.btn-main').click();
    await waitUntil(() => player.loads().length === 1, 'the film');
    player.emit('time', { currentTime: 1, duration: 6000 });
    player.emit('state', { state: 'playing' });
    for (let at = 2; at <= 1800; at += 200) player.emit('time', { currentTime: at, duration: 6000 });
    player.emit('time', { currentTime: 1800, duration: 6000 });
    await waitUntil(() => starts().length === 1, 'the report that it started');
    const asked = titleAsks('movie-2001');
    page.press('Escape');
    await waitUntil(() => playWord(page) !== null && titleAsks('movie-2001') > asked, 'back on its page, asked again');
    await waitMs(80);
    assert.equal(playWord(page), 'Resume', 'the service names no place yet, this device does');
    assert.ok(Math.abs(store.progress('movie-2001').at - 0.3) < 0.02, `at ${store.progress('movie-2001')?.at}`);
  });
}
