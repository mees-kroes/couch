// What a phone or a computer shows of a film outside of Couch: the card in the top bar, the media keys, a locked screen.
// And live TV that was stopped from there, which has no pause of its own.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { startFakeService } from './fake-service.mjs';
import { describeInPlayer, loadInPlayer } from '../site/js/bridge.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 25) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

function pretendPlayer() {
  const listeners = new Map();
  const calls = [];
  const emit = (event, payload = {}) => { for (const fn of [...(listeners.get(event) ?? [])]) fn(payload); };
  const said = (method) => (value) => { calls.push({ method, value }); };
  return {
    platform: 'android',
    calls,
    emit,
    canPlayLive: () => true,
    load: said('load'),
    describe: said('describe'),
    play: said('play'),
    pause: said('pause'),
    seek: said('seek'),
    stop: said('stop'),
    setExternalSubtitle: said('setExternalSubtitle'),
    setSubtitleTrack: said('setSubtitleTrack'),
    setAudioTrack: said('setAudioTrack'),
    getState: () => ({ currentTime: 0, duration: 3000 }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
  };
}

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  svc.state.hasLiveTv = true;
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
});

async function open(path) {
  const page = install({ url: `${svc.origin}${path}` });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: svc.state.imagesPrefix }));
  const player = pretendPlayer();
  globalThis.CouchPlayer = player;
  await import(`../site/js/main.js?c28=${run++}`);
  await waitUntil(() => page.screen.textContent);
  return { page, player };
}

const lastOf = (player, method) => player.calls.filter((c) => c.method === method).at(-1)?.value;

test('an episode goes to the player with its show, its place and its name, and with a whole address for its picture', async () => {
  const { player } = await open('/?view=phone&profile=maple-nora#/play/series-2002/1/2');
  await waitUntil(() => lastOf(player, 'load'));
  const loaded = lastOf(player, 'load');
  assert.ok(loaded.title, 'the name of the show');
  assert.match(loaded.line, /\S \S/, 'which episode');
  assert.ok(!loaded.line.includes('  '), 'one line of words, without the gap of the player itself');
  assert.match(loaded.picture, /^http:\/\/.+\/wide\//, 'a wide picture');
});

test('a film has a name and no second line', async () => {
  const { player } = await open('/?view=phone&profile=maple-nora#/play/movie-2001');
  await waitUntil(() => lastOf(player, 'load'));
  const loaded = lastOf(player, 'load');
  assert.ok(loaded.title);
  assert.equal(loaded.line, undefined);
});

test('live TV goes along with its channel and what is on, and hears of the next programme without starting again', async (t) => {
  const { page, player } = await open('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => page.screen.querySelectorAll('.live-tile[data-channel]').length >= 2);
  t.mock.timers.enable({ apis: ['setInterval', 'Date'], now: Date.now() });
  page.press('Enter');
  await waitUntil(() => lastOf(player, 'load'));
  const loaded = lastOf(player, 'load');
  assert.equal(loaded.isLive, true);
  assert.ok(loaded.title, 'the channel');
  assert.ok(loaded.line, 'and what is on now');
  player.emit('state', { state: 'playing' });
  assert.equal(lastOf(player, 'describe'), undefined, 'nothing new to say yet');

  t.mock.timers.tick(3 * 60 * 60 * 1000); // the programme is over
  await waitUntil(() => lastOf(player, 'describe'));
  const words = lastOf(player, 'describe');
  assert.equal(words.title, loaded.title);
  assert.equal(words.isLive, true);
  assert.notEqual(words.line, loaded.line);
  assert.equal(player.calls.filter((c) => c.method === 'load').length, 1);
});

test('live TV that was stopped from outside has a button to go on, and OK on the remote does the same', async () => {
  const { page, player } = await open('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => page.screen.querySelectorAll('.live-tile[data-channel]').length >= 2);
  page.press('Enter');
  await waitUntil(() => lastOf(player, 'load'));
  const button = page.screen.querySelector('.live-play');
  assert.equal(button.hidden, true);
  player.emit('state', { state: 'paused' });
  assert.equal(button.hidden, true, 'it has not even started');
  player.emit('state', { state: 'playing' });
  assert.equal(button.hidden, true);

  player.emit('state', { state: 'paused' }); // the earbuds are pulled out
  assert.equal(button.hidden, false);
  assert.ok(!page.screen.querySelector('.player').classList.contains('is-bar-hidden'), 'and which channel it is stays there');
  page.press('Enter');
  assert.equal(player.calls.at(-1).method, 'play');
  player.emit('state', { state: 'playing' });
  assert.equal(button.hidden, true);
});

test('an app that does not know the words yet just plays', () => {
  const seen = [];
  assert.equal(loadInPlayer({ load: (source) => seen.push(source) }, { url: 'https://cdn.example/a.mkv' }), true);
  assert.equal(seen[0].picture, undefined);
  describeInPlayer({}, { title: 'Channel' });
  describeInPlayer(null, { title: 'Channel' });
});

test('a browser shows the film on its media card, and the ten seconds there reach the page', () => {
  const listeners = {};
  const video = {
    currentTime: 0, duration: NaN, textTracks: [], paused: true,
    addEventListener: (name, fn) => { (listeners[name] ??= []).push(fn); },
    load() {}, pause() {}, play: () => Promise.resolve(), removeAttribute() {}, canPlayType: () => '',
  };
  const handlers = {};
  const session = {
    metadata: null,
    setActionHandler(name, fn) {
      if (name === 'seekforward' && this.isOld) throw new TypeError('unknown button');
      handlers[name] = fn;
    },
  };
  const root = { navigator: { mediaSession: session }, MediaMetadata: class { constructor(words) { Object.assign(this, words); } } };
  new Function('window', readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8'))(root);
  const player = root.CouchBridge.createHtml5Player(video);
  const keys = [];
  player.on('key', ({ action }) => keys.push(action));

  player.load({ url: 'https://cdn.example/a.mp4', title: 'Maple Street', line: 'S1 A2 · The Key', picture: 'https://couch.example/img/k/wide/a.jpg' });
  assert.equal(session.metadata.title, 'Maple Street');
  assert.equal(session.metadata.artist, 'S1 A2 · The Key');
  assert.deepEqual(session.metadata.artwork, [{ src: 'https://couch.example/img/k/wide/a.jpg' }]);
  handlers.seekbackward();
  handlers.seekforward();
  assert.deepEqual(keys, ['rewind', 'fastForward']);

  player.describe({ title: 'Beacon One', line: 'Harbour News', isLive: true });
  assert.equal(session.metadata.artist, 'Harbour News');
  assert.equal(handlers.seekforward, null, 'live TV cannot go on ten seconds');

  player.stop();
  assert.equal(session.metadata, null);

  session.isOld = true;
  player.load({ url: 'https://cdn.example/b.mp4', title: 'Another' });
  assert.equal(session.metadata.title, 'Another', 'a button the browser does not know does no harm');
});
