// The service is started again while somebody watches. The picture does not come through it, so nobody may notice.
import assert from 'node:assert/strict';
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

function createPlayer() {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  return {
    platform: 'android',
    loads: () => calls.filter((c) => c.method === 'load').map((c) => c.source),
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
    load(source) { calls.push({ method: 'load', source }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    seek(seconds) { state.currentTime = seconds; },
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
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once'];
  svc.state.firstFileMode = 'ok';
  svc.state.subtitlesPerPlay = true;
});

const LENGTH = 7200;
const starts = () => svc.state.playStarts.filter((s) => !s.body.early);

async function openFilm({ isPlaying = true } = {}) {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/play/movie-2001`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?again=${run++}`);
  if (!isPlaying) return { page, player };
  await waitUntil(() => player.loads().length === 1, 'the first file');
  player.emit('time', { currentTime: 5, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), 'the report that it started');
  return { page, player };
}

const words = (page) => page.screen.querySelector('.player-words').textContent;

test('another version after a restart: the film is asked for again without a word, and the version plays', async () => {
  const { page, player } = await openFilm();
  svc.state.startAgain();
  page.screen.querySelector('.player-quality').click();
  const rows = page.screen.querySelectorAll('.quality');
  rows[1].click();
  await waitUntil(() => player.loads().length === 2, 'the other version');
  assert.notEqual(player.loads()[1].url, player.loads()[0].url);
  assert.equal(starts().length, 2, 'asked for once more');
  assert.equal(store.broken.size, 0, 'nothing is crossed off');
  player.emit('time', { currentTime: 6, duration: LENGTH });
  player.emit('state', { state: 'playing' });
  svc.state.reports.length = 0;
  player.emit('state', { state: 'paused' });
  await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause'), 'the place in the new play');
});

test('"Try another one" after a restart gives another file of the same film', async () => {
  const { page, player } = await openFilm();
  svc.state.startAgain();
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.loads().length === 2, 'the next file');
  assert.equal(svc.state.rejects.length, 1);
  assert.equal(starts().length, 2);
});

test('other subtitles after a restart: the same film gives new addresses, and the words are there', async () => {
  const { page, player } = await openFilm();
  await waitUntil(() => { player.emit('time', { currentTime: 5, duration: LENGTH }); return words(page).includes('First line'); }, 'English words');
  svc.state.startAgain();
  svc.state.subtitleRequests.length = 0;
  page.screen.querySelector('.player-languages').click();
  const column = page.screen.querySelectorAll('.panel-column')[1];
  column.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch')).click();
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-nl-matched'), 'the Dutch subtitles');
  await waitUntil(() => { player.emit('time', { currentTime: 5, duration: LENGTH }); return words(page) !== '' && !words(page).includes('First line'); }, 'Dutch words');
  assert.equal(player.loads().length, 1, 'the picture went on');
  assert.equal(store.broken.size, 0, 'nothing is crossed off');
});

test('other subtitles while the film is already being asked for again: they wait for that answer', async () => {
  const { page, player } = await openFilm();
  await waitUntil(() => { player.emit('time', { currentTime: 5, duration: LENGTH }); return words(page).includes('First line'); }, 'English words');
  svc.state.startAgain();
  svc.state.slowPlayPolls = 3;
  player.emit('state', { state: 'paused' }); // the service has no such play any more
  await waitUntil(() => starts().length === 2, 'the film asked for again');
  page.screen.querySelector('.player-languages').click();
  page.screen.querySelectorAll('.panel-column')[1].querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch')).click();
  player.emit('state', { state: 'playing' });
  await waitUntil(() => { player.emit('time', { currentTime: 5, duration: LENGTH }); return words(page) !== '' && !words(page).includes('First line'); }, 'Dutch words');
  assert.equal(starts().length, 2, 'asked for once');
  assert.equal(store.broken.size, 0, 'nothing is crossed off');
});

test('a place the service cannot put anywhere makes the page ask for the film again, once', async () => {
  const { player } = await openFilm();
  svc.state.startAgain();
  svc.state.reports.length = 0;
  player.emit('state', { state: 'paused' });
  await waitUntil(() => starts().length === 2, 'the film asked for again');
  await waitMs(100);
  player.emit('state', { state: 'playing' });
  player.emit('state', { state: 'paused' });
  await waitUntil(() => svc.state.reports.length > 0, 'a place that is taken');
  assert.equal(starts().length, 2);
  assert.equal(player.loads().length, 1, 'the picture went on');
});

test('a restart while somebody waits for a film: the waiting goes on and the film comes', async () => {
  svc.state.slowPlayPolls = 4;
  const { page, player } = await openFilm({ isPlaying: false });
  await waitUntil(() => starts().length === 1, 'the question');
  svc.state.startAgain();
  svc.state.slowPlayPolls = 0;
  await waitUntil(() => player.loads().length === 1, 'the film');
  assert.equal(starts().length, 2);
  assert.equal(page.screen.querySelector('.loading-buttons')?.querySelectorAll('button').length ?? 0, 0, 'no apology');
});
