// Watching a channel like a real TV: lines, cover + BigNumber, bottom bar, channel list, keys, digits, radio, events, reload.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { forgetLines, forgetMine, lineOf, livePicture, takeOn } from '../site/js/live-data.js';
import { setLevel } from '../site/js/motion.js';
import { source } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
const realNow = Date.now.bind(Date);
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref?.(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref?.(); return t; };

const waitMs = (ms = 15) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = realNow() + timeoutMs;
  while (realNow() < deadline) {
    if (check()) return;
    await waitMs(10);
  }
  throw new Error('Timed out waiting for condition');
}
async function flushMicrotasks(n = 12) {
  for (let i = 0; i < n; i++) await Promise.resolve();
}

function createFakeBridge({ platform = 'tizen', canPlayLive = true } = {}) {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', paused: true };
  const emit = (event, payload = {}) => {
    if (event === 'state' && payload.state) {
      state.state = payload.state;
      state.paused = payload.state !== 'playing' && payload.state !== 'buffering';
    }
    for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
  };
  return {
    platform,
    calls,
    emit,
    canPlayLive: () => canPlayLive,
    load(src) { calls.push({ method: 'load', source: src, hasVideo: document.documentElement.classList.contains('has-video') }); state.state = 'loading'; },
    describe(words) { calls.push({ method: 'describe', words }); },
    play() { calls.push({ method: 'play' }); emit('state', { state: 'playing' }); },
    pause() { calls.push({ method: 'pause' }); emit('state', { state: 'paused' }); },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; state.paused = true; },
    setVolume(v) { calls.push({ method: 'setVolume', v }); },
    setMuted(m) { calls.push({ method: 'setMuted', m }); },
    getState: () => ({ ...state }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() { calls.push({ method: 'exit' }); },
  };
}

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.hasLiveTv = true;
  svc.state.can = [...svc.state.can, 'lists'];
  setLevel(null);
  forgetLines();
  forgetMine('maple-nora');
  takeOn();
});
afterEach(() => {
  setLevel(null);
  forgetLines();
  forgetMine('maple-nora');
  takeOn();
});

// Opens the real app on a channel (with an optional route.line via saved session) using the fake bridge.
async function openChannel({
  channel = 'ch-nl-1',
  line = null,
  view = 'tv',
  profile = 'maple-nora',
  bridge = createFakeBridge({ platform: view === 'desktop' ? 'web' : 'tizen' }),
  preloadLine = true,
  extraStored = null,
} = {}) {
  const token = svc.issueToken('maple');
  const hash = line ? '' : `#/channel/${channel}`;
  const url = `${svc.origin}/?view=${view}&profile=${profile}${hash}`;
  const page = install({ url, couchPlayer: bridge });
  page.stored.set('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  if (extraStored) {
    for (const [k, v] of extraStored) page.stored.set(k, v);
  }
  if (line) {
    const route = { name: 'play', channel, line };
    page.stored.set('couch-session', JSON.stringify({
      profileId: profile,
      stack: [{ route: { name: 'home' }, snap: null }, { route, snap: null }],
      titleId: null,
      at: realNow(),
    }));
  }
  await import(`../site/js/main.js?lp=${run++}`);
  if (line && view === 'tv') {
    await waitUntil(() => page.screen.querySelector('.person'));
    if (preloadLine) {
      await waitUntil(() => source.can('lists'));
      await lineOf(line.list, line.kind, profile).open({ at: channel });
    }
    page.screen.querySelector('.person').click();
  }
  await waitUntil(() => page.screen.querySelector('.player.is-live'));
  return { page, bridge };
}

test('next and previous step inside a line and wrap round at both ends; noteOn and route follow', async () => {
  const { page, bridge } = await openChannel({
    channel: 'ch-dead-first',
    line: { list: 'nl', kind: 'sport' },
  });
  const sport = lineOf('nl', 'sport', 'maple-nora');
  const lastIndex = sport.total - 1;
  assert.ok(lastIndex >= 2, `sport line has multiple channels (${sport.total})`);
  assert.equal(sport.at(0).id, 'ch-dead-first');

  const name = () => page.screen.querySelector('.live-bar-name').textContent;
  assert.equal(name(), 'Arena Sport 1');
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'sport', index: 0, id: 'ch-dead-first' });

  // Previous from index 0 wraps to lastIndex!
  page.press('ArrowDown');
  await waitUntil(() => sport.at(lastIndex));
  assert.equal(name(), sport.at(lastIndex).name);
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'sport', index: lastIndex, id: sport.at(lastIndex).id });

  // Next from lastIndex wraps back to 0!
  page.press('ArrowUp');
  assert.equal(name(), 'Arena Sport 1');
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'sport', index: 0, id: 'ch-dead-first' });

  // Next steps inside the sport line only (index 1 = Broken Arena 2, index 2 = Trackside Three).
  page.press('ArrowUp');
  assert.equal(name(), 'Broken Arena 2');
  page.press('ArrowUp');
  assert.equal(name(), 'Trackside Three');

  // The device keeps the place once somebody stands still on a channel, never at every step of a held key.
  const kept = () => JSON.parse(page.stored.get('couch-session')).stack.at(-1).route;
  assert.equal(kept().channel, 'ch-dead-first');
  await waitUntil(() => kept().channel === 'ch-sport-3');
  assert.deepEqual(kept().line, { list: 'nl', kind: 'sport' });

  assert.ok(bridge.calls.some((c) => c.method === 'stop'));
  page.press('Escape');
});

test('ten quick presses open only the last channel once, stop the old before asking, show number immediately, and wait 150 ms for uncached pictures', async (t) => {
  const { page, bridge } = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  bridge.emit('state', { state: 'playing' });
  await waitMs(20);

  const line = lineOf('nl', 'all', 'maple-nora');
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    const playsBefore = svc.state.livePlays.length;
    const loadsBefore = bridge.calls.filter((c) => c.method === 'load').length;
    const stopsBefore = bridge.calls.filter((c) => c.method === 'stop').length;

    // 1st press: immediate number & bar, stop old channel at once before any /play request; uncached picture waits 150 ms.
    page.press('ArrowUp');
    const ch2 = line.at(1);
    assert.equal(bridge.calls.filter((c) => c.method === 'stop').length, stopsBefore + 1, 'old channel stopped at once');
    assert.equal(document.documentElement.classList.contains('has-video'), false, 'backdrop off at once');
    assert.equal(svc.state.livePlays.length, playsBefore, 'not opened yet before 400 ms dwell');
    assert.equal(page.screen.querySelector('.live-number').hidden, false);
    assert.equal(page.screen.querySelector('.live-number-big').textContent, String(ch2.number));
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, ch2.name);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false);
    assert.equal(page.screen.querySelector('.live-cover').querySelector('.live-still'), null, 'uncached picture waits 150 ms after press');

    // 9 more quick presses (50 ms apart): number & bar change at once, uncached cover picture keeps waiting!
    for (let i = 0; i < 9; i++) {
      t.mock.timers.tick(50);
      page.press('ArrowUp');
    }
    const tenth = line.at(10);
    assert.equal(page.screen.querySelector('.live-number-big').textContent, String(tenth.number));
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, tenth.name);
    assert.equal(page.screen.querySelector('.live-cover').querySelector('.live-still'), null, 'while pressing quickly, uncached picture waits 150 ms');
    assert.equal(svc.state.livePlays.length, playsBefore, 'still zero /play calls while pressing quickly');

    // 150 ms after last press -> picture updates to 10th channel! Still no /play until 400 ms.
    t.mock.timers.tick(150);
    assert.equal(page.screen.querySelector('.live-cover').querySelector('.live-still')?.getAttribute('src'), livePicture(tenth, 'l', 60000));
    assert.equal(svc.state.livePlays.length, playsBefore, 'still waiting for 400 ms dwell');

    // At 399 ms -> still not opened; at 400 ms -> opens ONLY the 10th channel, once!
    t.mock.timers.tick(249);
    assert.equal(svc.state.livePlays.length, playsBefore);
    t.mock.timers.tick(1);
    await waitUntil(() => svc.state.livePlays.length === playsBefore + 1);
    assert.equal(svc.state.livePlays[playsBefore].channelId, tenth.id, 'only the 10th channel is opened');
    await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === loadsBefore + 1);

    // Every stop occurred before the new load.
    const lastStop = bridge.calls.map((c) => c.method).lastIndexOf('stop');
    const lastLoad = bridge.calls.map((c) => c.method).lastIndexOf('load');
    assert.ok(lastStop >= 0 && lastStop < lastLoad, 'stop precedes load');

    // Cover stays visible through buffering and disappears only when video moves (playing).
    bridge.emit('state', { state: 'buffering' });
    t.mock.timers.tick(500);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false, 'cover stays during buffering');
    assert.equal(page.screen.querySelector('.live-number').hidden, false, 'number stays during buffering');

    bridge.emit('state', { state: 'playing' });
    assert.equal(document.documentElement.classList.contains('has-video'), true, 'setVideoBackdrop(true) first');
    t.mock.timers.tick(299);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false, 'cover fades over 300 ms');
    t.mock.timers.tick(1);
    assert.equal(page.screen.querySelector('.live-cover').hidden, true, 'cover hidden after 300 ms fade');
    assert.equal(page.screen.querySelector('.live-number').hidden, false, 'number stays 800 ms after cover fades');
    t.mock.timers.tick(799);
    assert.equal(page.screen.querySelector('.live-number').hidden, false);
    t.mock.timers.tick(1);
    assert.equal(page.screen.querySelector('.live-number').hidden, true, 'number gone 800 ms after cover fade');

    // Light motion uses 120 ms cover fade.
    setLevel('light');
    page.press('ArrowUp');
    t.mock.timers.tick(400);
    await waitUntil(() => svc.state.livePlays.length === playsBefore + 2);
    await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === loadsBefore + 2);
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(119);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false);
    t.mock.timers.tick(1);
    assert.equal(page.screen.querySelector('.live-cover').hidden, true, 'light device hides cover after 120 ms');

    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('neighbour prefetch: 1.5 s after playing (next & prev, at most 4, renewed every 60 s), next two after /play, and instant swap when already loaded', async (t) => {
  const { page, bridge } = await openChannel({
    channel: 'ch-dark-logo',
    line: { list: 'nl', kind: 'all' },
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  const line = lineOf('nl', 'all', 'maple-nora');
  assert.equal(line.indexOf('ch-dark-logo'), 1);

  const origCreate = document.createElement.bind(document);
  const createdImgs = [];
  document.createElement = (tag) => {
    const node = origCreate(tag);
    if (tag === 'img') createdImgs.push(node);
    return node;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1499);
    assert.equal(createdImgs.length, 0, 'nothing prefetched before 1.5 s');

    // 1.5 s after playing: next (index 2) and previous (index 0) prefetched with 60s stamp.
    t.mock.timers.tick(1);
    const firstBatch = createdImgs.map((i) => i.getAttribute('src'));
    assert.deepEqual(firstBatch, [livePicture(line.at(2), 'l', 60000), livePicture(line.at(0), 'l', 60000)]);

    // Mark index 2's prefetched image as loaded, and also trigger next 60s renewal.
    createdImgs[0].fire('load');
    t.mock.timers.tick(60000);
    const secondBatch = createdImgs.slice(2).map((i) => i.getAttribute('src'));
    assert.deepEqual(secondBatch, [livePicture(line.at(2), 'l', 60000), livePicture(line.at(0), 'l', 60000)]);
    // Mark index 2's refreshed prefetched image as loaded; pressing Up shows index 2 AT ONCE without warming +1/+2 yet.
    createdImgs[2].fire('load');
    const beforePress = createdImgs.length;
    const loadsBeforePress = bridge.calls.filter((c) => c.method === 'load').length;
    page.press('ArrowUp'); // moves to index 2 (already loaded -> immediate still, no ahead warm on the press itself)
    assert.equal(page.screen.querySelector('.live-cover').querySelector('.live-still')?.getAttribute('src'), livePicture(line.at(2), 'l', 60000), 'already-loaded neighbour shows at once on press');
    const onPress = createdImgs.slice(beforePress).map((i) => i.getAttribute('src'));
    assert.equal(onPress.includes(livePicture(line.at(3), 'l', 60000)), false, 'press itself does not warm +1 ahead');
    assert.equal(onPress.includes(livePicture(line.at(4), 'l', 60000)), false, 'press itself does not warm +2 ahead');

    // After 400 ms dwell and /play answer -> warms +1 (index 3) and +2 (index 4) in the zap direction!
    t.mock.timers.tick(400);
    await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === loadsBeforePress + 1);
    const afterOpen = createdImgs.slice(beforePress).map((i) => i.getAttribute('src'));
    assert.ok(afterOpen.includes(livePicture(line.at(3), 'l', 60000)), 'warms +1 ahead after /play answers');
    assert.ok(afterOpen.includes(livePicture(line.at(4), 'l', 60000)), 'warms +2 ahead after /play answers');

    // Mark index 3's prefetched img as loaded; pressing Up switches picture AT ONCE without waiting 150 ms!
    const img3 = createdImgs.find((i) => i.getAttribute('src') === livePicture(line.at(3), 'l', 60000));
    img3.fire('load');
    t.mock.timers.tick(50);
    page.press('ArrowUp'); // index 3 already loaded
    assert.equal(page.screen.querySelector('.live-cover').querySelector('.live-still')?.getAttribute('src'), livePicture(line.at(3), 'l', 60000), 'already-loaded picture shows at once');

    // Direct cap check: LiveCover keeps at most 4 prefetched img elements.
    const { LiveCover } = await import('../site/js/live-player.js');
    const { BigNumber } = await import('../site/js/live-number.js');
    const capCover = new LiveCover({ number: new BigNumber({ find: async () => null, go: () => {} }) });
    capCover.warm([line.at(0), line.at(1), line.at(2), line.at(3), line.at(4), line.at(5)]);
    assert.equal(capCover.kept.size, 4, 'keeps at most 4 prefetched img elements');
    capCover.destroy();

    page.press('Escape');
  } finally {
    document.createElement = origCreate;
    t.mock.timers.reset();
  }
});

test('radio keeps black cover with centered logo and drops only the number; no-picture channel is plain black with number', async (t) => {
  svc.state.lineChannels = [
    { id: 'ch-tv-nopic', name: 'Quiet TV', country: 'NL', kind: 'general', number: 1, logo: 'live-bright.png', picture: false, sources: 1, now: null, next: null },
    { id: 'ch-radio-1', name: 'Radio Kite', country: 'NL', kind: 'radio', number: 800, logo: 'live-bright.png', picture: true, sources: 1, now: null, next: null },
  ];
  const { page, bridge } = await openChannel({
    channel: 'ch-tv-nopic',
    line: { list: 'nl', kind: 'all' },
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));

  // Non-radio channel without picture: cover visible, no .live-still, not .is-radio (CSS hides .live-center), number visible.
  const cover = page.screen.querySelector('.live-cover');
  assert.equal(cover.hidden, false);
  assert.equal(cover.classList.contains('is-radio'), false);
  assert.equal(cover.querySelector('.live-still'), null);
  assert.ok(cover.querySelector('.live-pic').classList.contains('is-no-pic'));
  assert.equal(page.screen.querySelector('.live-number-big').textContent, '1');
  page.press('Escape');

  // Radio channel: never fetches -l.jpg, cover stays forever with .is-radio + centered logo, only number goes!
  const radioBridge = createFakeBridge({ platform: 'tizen' });
  const r = await openChannel({
    channel: 'ch-radio-1',
    line: { list: 'nl', kind: 'radio' },
    bridge: radioBridge,
  });
  await waitUntil(() => radioBridge.calls.some((c) => c.method === 'load'));
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  try {
    const rCover = r.page.screen.querySelector('.live-cover');
    assert.equal(rCover.hidden, false);
    assert.ok(rCover.classList.contains('is-radio'));
    assert.equal(rCover.querySelector('.live-still'), null, 'radio never fetches a live picture');
    assert.ok(rCover.querySelector('.live-center')?.querySelector('.ch-logo'), 'radio shows logo in the middle');
    assert.equal(r.page.screen.querySelector('.live-number-big').textContent, '800');

    radioBridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(5000);
    assert.equal(rCover.hidden, false, 'radio cover stays the whole time');
    assert.equal(r.page.screen.querySelector('.live-number').hidden, true, 'only the number goes');
    r.page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('failing channel tries second source on timeout/error, and when all fail hides cover & number on black', async (t) => {
  const { page, bridge } = await openChannel({
    channel: 'ch-dead-first',
    line: { list: 'nl', kind: 'sport' },
  });
  await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === 1);
  assert.equal(svc.state.livePlays[0].source, 0);

  // Error on source 0 -> stops and opens source 1!
  bridge.emit('error', { code: 'DEAD' });
  await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === 2);
  assert.equal(svc.state.livePlays[1].channelId, 'ch-dead-first');
  assert.equal(svc.state.livePlays[1].source, 1);

  // Zap to ch-all-dead (both sources fail): cover & number disappear, error message stands in middle, bar stays visible.
  page.press('ArrowUp');
  await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === 3);
  assert.ok(svc.state.livePlays.some((p) => p.channelId === 'ch-all-dead' && p.source === 0));
  bridge.emit('error', { code: 'DEAD' });
  await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === 4);
  assert.ok(svc.state.livePlays.some((p) => p.channelId === 'ch-all-dead' && p.source === 1));
  bridge.emit('error', { code: 'DEAD' });
  await waitUntil(() => !page.screen.querySelector('.live-error').hidden);

  assert.equal(page.screen.querySelector('.live-error').textContent, 'This channel isn’t playing right now.');
  assert.equal(page.screen.querySelector('.live-cover').hidden, true, 'no picture on failure');
  assert.equal(page.screen.querySelector('.live-number').hidden, true, 'no number on failure');
  assert.equal(page.screen.querySelector('.player').classList.contains('is-bar-hidden'), false, 'bar stays visible');
  assert.equal(document.documentElement.classList.contains('has-video'), false, 'backdrop is black');

  // OK on failed channel does NOT open the channel list.
  page.press('Enter');
  assert.equal(page.screen.querySelector('.live-list'), null);
  page.press('Escape');
});

test('a channel tries each of its lines once, says which one had no picture, and only then gives up', async () => {
  svc.state.liveWays.set('ch-nl-1', [2, 1]);
  const { page, bridge } = await openChannel({ channel: 'ch-nl-1' });
  const loads = () => bridge.calls.filter((c) => c.method === 'load').map((c) => c.source.url.split('/').pop());
  await waitUntil(() => loads().length === 1);
  assert.deepEqual(svc.state.livePlays[0].tried, []);

  // A line without a picture plays a few seconds of black and ends.
  bridge.emit('state', { state: 'playing' });
  bridge.emit('ended');
  await waitUntil(() => loads().length === 2);
  assert.deepEqual(svc.state.livePlays[1].tried, [{ source: 0, way: 0 }]);
  assert.equal(svc.state.livePlays[1].isEmpty, true);

  // An error says nothing about the picture.
  bridge.emit('error', { code: 'DEAD' });
  await waitUntil(() => loads().length === 3);
  assert.deepEqual(svc.state.livePlays[2].tried, [{ source: 0, way: 0 }, { source: 0, way: 1 }]);
  assert.equal(svc.state.livePlays[2].isEmpty, false);
  assert.equal(page.screen.querySelector('.live-error').hidden, true, 'nothing is said while there is a line left');
  assert.deepEqual(loads(), ['ch-nl-1-0-0.m3u8', 'ch-nl-1-0-1.m3u8', 'ch-nl-1-1-0.m3u8']);

  bridge.emit('error', { code: 'DEAD' });
  await waitUntil(() => !page.screen.querySelector('.live-error').hidden);
  assert.equal(svc.state.livePlays.length, 4, 'asked once more, and there was nothing left');
  assert.equal(loads().length, 3);
  page.press('Escape');
});

test('a channel that breaks after a while comes back by itself; right after the start its next line gets a turn', async (t) => {
  svc.state.liveWays.set('ch-nl-1', [3]);
  t.mock.timers.enable({ apis: ['Date'], now: 1_800_000_000_000 });
  try {
    const { page, bridge } = await openChannel({ channel: 'ch-nl-1' });
    const loads = () => bridge.calls.filter((c) => c.method === 'load').map((c) => c.source.url.split('/').pop());
    const cover = () => page.screen.querySelector('.live-cover');
    await waitUntil(() => loads().length === 1);
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.setTime(1_800_000_000_000 + 3_600_000);
    bridge.emit('state', { state: 'buffering' });
    bridge.emit('error', { code: 'NET' });
    assert.equal(cover().hidden, false, 'its own picture stands there again while it comes back');
    await waitUntil(() => loads().length === 2);
    assert.deepEqual(svc.state.livePlays.at(-1).tried, [], 'the same line first: it had been fine for an hour');
    assert.equal(loads()[1], 'ch-nl-1-0-0.m3u8');

    bridge.emit('state', { state: 'playing' });
    t.mock.timers.setTime(1_800_000_000_000 + 3_600_000 + 10_000);
    bridge.emit('error', { code: 'NET' });
    await waitUntil(() => loads().length === 3);
    assert.equal(loads()[2], 'ch-nl-1-0-1.m3u8', 'broken again within half a minute: the next one');

    // Nobody waits longer than this for one channel, however many lines it has.
    t.mock.timers.setTime(1_800_000_000_000 + 3_600_000 + 41_000);
    bridge.emit('error', { code: 'NET' });
    await waitUntil(() => !page.screen.querySelector('.live-error').hidden);
    assert.equal(loads().length, 3);
    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('a channel that somebody paused never begins to talk by itself', async () => {
  svc.state.liveWays.set('ch-nl-1', [3]);
  const { page, bridge } = await openChannel({ channel: 'ch-nl-1' });
  const loads = () => bridge.calls.filter((c) => c.method === 'load').length;
  await waitUntil(() => loads() === 1);
  bridge.emit('state', { state: 'playing' });
  bridge.emit('state', { state: 'paused' });
  bridge.emit('error', { code: 'NET' });
  await waitUntil(() => !page.screen.querySelector('.live-error').hidden);
  await waitMs(30);
  assert.equal(loads(), 1);
  assert.equal(svc.state.livePlays.length, 1);
  page.press('Escape');
});

test('a channel somebody left before it had a picture is opened anew when they are back; stopped in front of them it gets a button', async (t) => {
  svc.state.liveWays.set('ch-nl-1', [3]);
  const { page, bridge } = await openChannel({ channel: 'ch-nl-1', view: 'phone', bridge: createFakeBridge({ platform: 'android' }) });
  const loads = () => bridge.calls.filter((c) => c.method === 'load').length;
  await waitUntil(() => loads() === 1);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: realNow() });
  try {
    document.visibilityState = 'hidden';
    document.fire('visibilitychange');
    bridge.emit('state', { state: 'paused' });
    t.mock.timers.tick(10 * 60000);
    await waitMs(30);
    assert.equal(loads(), 1, 'its lines are not used up while nobody looks');
    assert.equal(page.screen.querySelector('.live-error').hidden, true);
    document.visibilityState = 'visible';
    document.fire('visibilitychange');
    await waitUntil(() => loads() === 2);
    assert.deepEqual(svc.state.livePlays.at(-1).tried, [], 'from its first line');

    bridge.emit('state', { state: 'paused' });
    const button = page.screen.querySelector('.live-play');
    assert.equal(button.hidden, true);
    t.mock.timers.tick(600);
    assert.equal(button.hidden, false, 'somebody still looks: it was stopped');
    assert.equal(page.screen.querySelector('.live-number').hidden, true, 'the big number would lie over the button');
    t.mock.timers.tick(60000);
    await waitMs(30);
    assert.equal(loads(), 2);
    button.click();
    await waitUntil(() => loads() === 3);
    bridge.emit('state', { state: 'playing' });
    assert.equal(button.hidden, true);
    page.press('Escape');
  } finally {
    document.visibilityState = 'visible';
    t.mock.timers.reset();
  }
});

test('a browser that starts nothing before a press shows the play button; the channel is not to blame', async () => {
  svc.state.liveWays.set('ch-nl-1', [3]);
  const { page, bridge } = await openChannel({ channel: 'ch-nl-1', view: 'desktop', bridge: createFakeBridge({ platform: 'web' }) });
  const loads = () => bridge.calls.filter((c) => c.method === 'load').length;
  await waitUntil(() => loads() === 1);
  bridge.emit('error', { code: 'AUTOPLAY_BLOCKED' });
  await waitMs(30);
  const button = page.screen.querySelector('.live-play');
  assert.equal(button.hidden, false);
  assert.equal(page.screen.querySelector('.live-number').hidden, true, 'the big number would lie over the button');
  assert.equal(page.screen.querySelector('.live-error').hidden, true);
  assert.equal(loads(), 1, 'the next line would be refused as well');
  assert.equal(bridge.calls.at(-1).method, 'stop', 'a provider often allows one stream at a time');
  button.click();
  await waitUntil(() => loads() === 2);
  assert.deepEqual(svc.state.livePlays.at(-1).tried, [], 'from its first line');
  bridge.emit('state', { state: 'playing' });
  assert.equal(button.hidden, true);
  page.press('Escape');
});

test('the bar and the channel list are never up together, and a channel that gives up leaves the list open to pick another one', async () => {
  const { page, bridge } = await openChannel({ channel: 'ch-nl-1', line: { list: 'nl', kind: 'all' } });
  const loads = () => bridge.calls.filter((c) => c.method === 'load').length;
  const isBarAway = () => page.screen.querySelector('.player').classList.contains('is-bar-hidden');
  const list = () => page.screen.querySelector('.live-list');
  await waitUntil(() => loads() === 1);
  bridge.emit('state', { state: 'playing' });
  assert.equal(isBarAway(), false, 'the bar tells what is on');

  page.press('Enter');
  assert.ok(list());
  assert.equal(isBarAway(), true, 'the list has the picture to itself');
  bridge.emit('state', { state: 'buffering' });
  bridge.emit('state', { state: 'playing' });
  assert.equal(isBarAway(), true, 'and keeps it');
  page.press('Escape');
  assert.equal(list(), null);
  assert.equal(isBarAway(), true, 'back to the bare picture');

  // The same while a channel has not come yet: closing the list brings the bar back.
  page.press('ArrowUp');
  await waitUntil(() => loads() === 2);
  page.press('Enter');
  assert.equal(isBarAway(), true);
  page.press('Escape');
  assert.equal(isBarAway(), false, 'nothing to look at yet, so the bar stays');

  // It gives up while somebody goes through the list.
  page.press('Enter');
  for (let source = 0; source < 4 && !page.screen.querySelector('.player').classList.contains('is-failed'); source++) {
    const before = loads();
    bridge.emit('error', { code: 'DEAD' });
    await waitMs(60);
    if (loads() === before) break;
  }
  await waitUntil(() => page.screen.querySelector('.player').classList.contains('is-failed'));
  assert.ok(list(), 'the list stays under their hands');
  assert.equal(isBarAway(), true);
  page.press('ArrowDown');
  page.press('ArrowDown');
  const wanted = list().querySelector('.live-list-row.is-focus').dataset.channel;
  page.press('Enter');
  await waitUntil(() => svc.state.livePlays.some((play) => play.channelId === wanted));
  assert.equal(list(), null);
  assert.equal(isBarAway(), false);
  assert.equal(page.screen.querySelector('.player').classList.contains('is-failed'), false);

  // The list key opens it on a channel that gave up, too.
  await waitUntil(() => bridge.calls.at(-1).method === 'load');
  for (let source = 0; source < 4 && !page.screen.querySelector('.player').classList.contains('is-failed'); source++) {
    bridge.emit('error', { code: 'DEAD' });
    await waitMs(60);
  }
  assert.equal(isBarAway(), false);
  page.down('', { keyCode: 10073 });
  assert.ok(list());
  page.press('Escape');
  assert.equal(isBarAway(), false, 'a channel that gave up keeps its bar');
  page.press('Escape');
});

test('bar: with guide + episode + next, without guide, for an event, desktop mouse wake & buttons, phone without list', async (t) => {
  const base = realNow();
  const eventStart = new Date(2026, 11, 30, 21, 0, 0).getTime();
  svc.state.lineChannels = [
    {
      id: 'ch-guided', name: 'Beacon One', country: 'NL', kind: 'general', number: 11, logo: 'live-bright.png', sources: 1,
      now: { name: 'A Made-up Show', episode: 'The Long Road', start_at: base - 20 * 60000, end_at: base + 40 * 60000 },
      next: { name: 'Another One', episode: null, start_at: base + 40 * 60000, end_at: base + 100 * 60000 },
    },
    { id: 'ch-bare', name: 'Plain Wave', country: 'NL', kind: 'general', number: 12, logo: null, sources: 1, now: null, next: null },
    { id: 'ch-event', name: 'North FC - South FC', country: 'NL', kind: 'events', number: null, logo: null, sources: 1, about: 'Lantern Cup', starts_at: eventStart, now: null, next: null },
  ];

  // TV: guided with episode + next -> no guide -> event
  const tv = await openChannel({ channel: 'ch-guided', line: { list: 'nl', kind: 'all' }, view: 'tv' });
  const bar = () => tv.page.screen.querySelector('.live-bar');
  assert.ok(bar().querySelector('.live-bar-logo').querySelector('.ch-logo'));
  assert.equal(bar().querySelector('.live-bar-num').textContent, '11');
  assert.equal(bar().querySelector('.live-bar-name').textContent, 'Beacon One');
  assert.equal(bar().querySelector('.live-bar-now').textContent, 'A Made-up Show');
  assert.equal(bar().querySelector('.live-bar-episode').hidden, false);
  assert.equal(bar().querySelector('.live-bar-episode').textContent, 'The Long Road');
  assert.equal(bar().querySelector('.live-bar-time').hidden, false);
  assert.ok(bar().querySelector('.live-bar-time').querySelector('.bar').querySelector('i'));
  assert.equal(bar().querySelector('.live-bar-right').hidden, false);
  assert.equal(bar().querySelector('.live-bar-then-label').textContent, 'Next');
  assert.ok(bar().querySelector('.live-bar-then-show').textContent.includes('Another One'));
  assert.equal(bar().querySelector('.live-bar-actions'), null, 'no buttons on TV bar');

  // No guide: only left part shown.
  tv.page.press('ArrowUp');
  assert.equal(bar().querySelector('.live-bar-name').textContent, 'Plain Wave');
  assert.equal(bar().querySelector('.live-bar-mid').hidden, true);
  assert.equal(bar().querySelector('.live-bar-right').hidden, true);
  tv.page.press('Escape');

  // Event: left "Events", middle event name + about + start time, no time line, BigNumber shows event name.
  const ev = await openChannel({ channel: 'ch-event', line: { list: 'nl', kind: 'events' }, view: 'tv' });
  const evBar = ev.page.screen.querySelector('.live-bar');
  assert.equal(evBar.querySelector('.live-bar-kind').hidden, false);
  assert.equal(evBar.querySelector('.live-bar-kind').textContent, 'Events');
  assert.equal(evBar.querySelector('.live-bar-logo').hidden, true);
  assert.equal(evBar.querySelector('.live-bar-now').textContent, 'North FC - South FC');
  assert.equal(evBar.querySelector('.live-bar-episode').textContent, 'Lantern Cup · 21:00');
  assert.equal(evBar.querySelector('.live-bar-time').hidden, true, 'no time line for events');
  assert.equal(evBar.querySelector('.live-bar-right').hidden, true);
  assert.equal(ev.page.screen.querySelector('.live-number-big').hidden, true);
  assert.equal(ev.page.screen.querySelector('.live-number-name').textContent, 'North FC - South FC');
  ev.page.press('Escape');

  // Desktop: next/prev round buttons + Channels button, and moving mouse wakes the bar!
  const desk = await openChannel({ channel: 'ch-guided', line: { list: 'nl', kind: 'all' }, view: 'desktop' });
  await waitUntil(() => desk.bridge.calls.some((c) => c.method === 'load'));
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    const deskBar = desk.page.screen.querySelector('.live-bar');
    assert.equal(deskBar.querySelector('.live-bar-actions').querySelectorAll('.round').length, 2);
    assert.equal(deskBar.querySelector('.live-bar-list-btn').textContent, 'Channels');
    desk.bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(4000);
    assert.ok(desk.page.screen.querySelector('.player').classList.contains('is-bar-hidden'));
    desk.page.screen.querySelector('.player').fire('mousemove');
    assert.equal(desk.page.screen.querySelector('.player').classList.contains('is-bar-hidden'), false, 'mouse move brings bar back');
    desk.page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }

  // Phone: two round buttons, NO Channels button, list never opens.
  const phone = await openChannel({ channel: 'ch-guided', line: { list: 'nl', kind: 'all' }, view: 'phone' });
  const phoneBar = phone.page.screen.querySelector('.live-bar');
  assert.equal(phoneBar.querySelector('.live-bar-actions').querySelectorAll('.round').length, 2);
  assert.equal(phoneBar.querySelector('.live-bar-list-btn'), null, 'no Channels button on phone');
  phone.page.down('ChannelList', { keyCode: 10073 });
  assert.equal(phone.page.screen.querySelector('.live-list'), null, 'list never opens on phone');
  phone.page.press('Escape');
});

test('end of a programme advances the time line, renews at most once a minute, and repaints with the fresh card', async (t) => {
  const start = realNow();
  svc.state.lineChannels = [
    {
      id: 'ch-nl-1', name: 'Beacon One', country: 'NL', kind: 'general', number: 1, logo: 'live-bright.png', sources: 1,
      now: { name: 'First Show', episode: 'Ep 1', start_at: start - 50 * 60000, end_at: start + 10000 },
      next: { name: 'Second Show', episode: null, start_at: start + 10000, end_at: start + 60 * 60000 },
    },
  ];
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: start });
  try {
    const { page, bridge } = await openChannel({ channel: 'ch-nl-1', line: { list: 'nl', kind: 'all' } });
    await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));

    const readScale = () => parseFloat(page.screen.querySelector('.live-bar-time').querySelector('.bar').querySelector('i').style.transform.match(/scaleX\(([\d.]+)\)/)[1]);
    const scaleBefore = readScale();

    svc.state.lineAsks.length = 0;
    let renewCount = 0;
    svc.state.livePlan = (card) => {
      renewCount += 1;
      if (renewCount === 1) {
        return {
          ...card,
          now: { name: 'Second Show', episode: 'Part Two', start_at: start + 10000, end_at: start + 60 * 60000 },
          next: { name: 'Third Show', episode: null, start_at: start + 60 * 60000, end_at: start + 120 * 60000 },
        };
      }
      return card;
    };

    // Advance 5 s before end -> time line moves forward with the clock.
    t.mock.timers.tick(5000);
    // Advance past endAt (+10.1 s total) -> renew runs and fresh card repaints the bar!
    t.mock.timers.tick(6000);
    await waitUntil(() => page.screen.querySelector('.live-bar-episode').textContent === 'Part Two');
    assert.equal(page.screen.querySelector('.live-bar-now').textContent, 'Second Show');
    assert.ok(page.screen.querySelector('.live-bar-then-show').textContent.includes('Third Show'));
    assert.ok(scaleBefore > 0.5 && readScale() < 0.1, 'new programme starts near left of time line');
    const asksAfterFirst = svc.state.lineAsks.length;
    assert.equal(asksAfterFirst, 1);

    // Force an already-ended programme again right away -> throttled within 60 s!
    svc.state.livePlan = (card) => ({
      ...card,
      now: { name: 'Short Show', episode: null, start_at: start, end_at: start + 15000 },
      next: null,
    });
    const line = lineOf('nl', 'all', 'maple-nora');
    await line.renew(0, 1);
    const asksBeforeThrottle = svc.state.lineAsks.length;
    t.mock.timers.tick(30000); // still < 60 s since last player-triggered renew
    await flushMicrotasks();
    assert.equal(svc.state.lineAsks.length, asksBeforeThrottle, 'renew throttled to at most once a minute');

    t.mock.timers.tick(31000); // now > 60 s -> renews once more!
    await waitUntil(() => svc.state.lineAsks.length > asksBeforeThrottle);
    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('channel list: opens on current row, moves and wraps, OK switches or closes on same, Back/Right/idle/click-beside close, and virtualizes 3000 channels', async (t) => {
  svc.state.lineChannels = Array.from({ length: 3000 }, (_, i) => ({
    id: `ch-big-${i + 1}`,
    name: `Channel ${i + 1}`,
    country: 'NL',
    kind: 'general',
    number: i + 1,
    logo: 'live-bright.png',
    sources: 1,
    now: { name: `Show ${i + 1}`, start_at: realNow() - 600000, end_at: realNow() + 1800000 },
    next: null,
  }));

  const { page, bridge } = await openChannel({
    channel: 'ch-big-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  bridge.emit('state', { state: 'playing' });

  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  try {
    // OK opens list on current channel (index 0) and shows the bar; slides in 24 px + opacity over 240 ms.
    document.animations = [];
    page.press('Enter');
    const list = () => page.screen.querySelector('.live-list');
    assert.ok(list(), 'list opened on OK');
    const slideIn = document.animations.find((a) => a.target === list());
    assert.equal(slideIn?.options.duration, 240);
    assert.equal(slideIn?.frames[0].transform, 'translate3d(-24px, 0, 0)');
    assert.equal(list().querySelector('.live-list-head').textContent, 'the Netherlands');
    assert.equal(list().querySelector('.live-list-row.is-focus').dataset.channel, 'ch-big-1');

    // Only rows on screen + 2 exist in DOM even in a 3000-channel line!
    const domRows = list().querySelectorAll('.live-list-row').length;
    assert.ok(domRows > 0 && domRows <= 12, `bounded DOM rows (${domRows} of 3000)`);

    // OK on the channel already on ONLY closes without stopping/reloading!
    const loadsBefore = bridge.calls.filter((c) => c.method === 'load').length;
    const stopsBefore = bridge.calls.filter((c) => c.method === 'stop').length;
    page.press('Enter');
    assert.equal(list(), null, 'OK on same channel closes list');
    assert.equal(bridge.calls.filter((c) => c.method === 'load').length, loadsBefore, 'did not reload stream');
    assert.equal(bridge.calls.filter((c) => c.method === 'stop').length, stopsBefore, 'did not stop stream');

    // Open again, press Up at index 0 -> wraps to index 2999 (initially unloaded -> empty dark row, then fills when arrived!).
    page.press('Enter');
    page.press('ArrowUp');
    const wrapped = list().querySelector('.live-list-row.is-focus');
    assert.equal(wrapped.dataset.index, '2999');
    assert.ok(list().querySelectorAll('.live-list-row').length <= 12, 'still bounded at bottom of 3000 channels');
    await waitUntil(() => list().querySelector('.live-list-row.is-focus')?.dataset.channel === 'ch-big-3000');
    assert.equal(list().querySelector('.live-list-row.is-focus').querySelector('.live-list-name').textContent, 'Channel 3000');

    // Right closes list without switching.
    page.press('ArrowRight');
    assert.equal(list(), null, 'Right closes list');
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Channel 1');

    // Back closes list without leaving player; 2nd Back would leave. On light devices, list uses opacity only.
    setLevel('light');
    document.animations = [];
    page.press('Enter');
    assert.ok(list());
    const lightIn = document.animations.find((a) => a.target === list());
    assert.equal(lightIn?.frames[0].transform, undefined, 'light device animates opacity only');
    setLevel(null);
    page.press('Escape');
    assert.equal(list(), null, 'Back closes list');
    assert.ok(page.screen.querySelector('.player.is-live'), 'still in player after closing list');

    // 20 seconds without a press closes the list by itself; minute timer renews rows in view while kept open.
    page.press('Enter');
    assert.ok(list());
    t.mock.timers.tick(19999);
    assert.ok(list(), 'still open before 20 s');
    t.mock.timers.tick(1);
    assert.equal(list(), null, 'auto-closed at 20 s');

    // Keep list alive past 60 s via presses -> line.renew fires for rows in view!
    page.press('Enter');
    const asksBeforeRenew = svc.state.lineAsks.length;
    for (let i = 0; i < 4; i++) {
      t.mock.timers.tick(16000);
      page.press('ArrowDown');
    }
    await waitUntil(() => svc.state.lineAsks.length > asksBeforeRenew);

    // OK on another channel puts it on and closes the list!
    const targetId = list().querySelector('.live-list-row.is-focus').dataset.channel;
    assert.notEqual(targetId, 'ch-big-1');
    page.press('Enter');
    assert.equal(list(), null);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, targetId.replace('ch-big-', 'Channel '));
    await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === targetId));

    // Channel key while list is open closes it and goes to next channel!
    page.press('Enter');
    assert.ok(list());
    page.down('ChannelUp');
    assert.equal(list(), null, 'channel key closes list');
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Channel 6');

    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }

  // Desktop: Channels button opens list, wheel scrolls, click row picks, click beside closes.
  const desk = await openChannel({ channel: 'ch-big-1', line: { list: 'nl', kind: 'all' }, view: 'desktop' });
  desk.page.screen.querySelector('.live-bar-list-btn').click();
  assert.ok(desk.page.screen.querySelector('.live-list'), 'desktop button opens list');
  desk.page.screen.querySelector('.live-list').fire('wheel', { deltaY: 288 });
  assert.ok(desk.page.screen.querySelectorAll('.live-list-row').some((r) => Number(r.dataset.index) > 3), 'wheel scrolled rows');
  desk.page.screen.querySelector('.player-picture').click();
  assert.equal(desk.page.screen.querySelector('.live-list'), null, 'click beside list closes it');

  desk.page.screen.querySelector('.live-bar-list-btn').click();
  const row2 = desk.page.screen.querySelectorAll('.live-list-row').find((r) => r.dataset.channel === 'ch-big-2');
  row2.click();
  assert.equal(desk.page.screen.querySelector('.live-list'), null);
  assert.equal(desk.page.screen.querySelector('.live-bar-name').textContent, 'Channel 2');
  desk.page.press('Escape');
});

test('digits: type, OK at once, Back cancels (peel order: digits then list), unknown number, and number of another kind / radio', async (t) => {
  svc.state.lineChannels = [
    { id: 'ch-sp-1', name: 'Sport One', country: 'NL', kind: 'sport', number: 1, sources: 1 },
    { id: 'ch-gen-12', name: 'General Twelve', country: 'NL', kind: 'general', number: 12, sources: 1 },
    { id: 'ch-rad-800', name: 'Radio Eight', country: 'NL', kind: 'radio', number: 800, sources: 1 },
  ];
  const { page, bridge } = await openChannel({
    channel: 'ch-sp-1',
    line: { list: 'nl', kind: 'sport' },
    view: 'tv',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1200); // cover and channel number have left
    assert.equal(page.screen.querySelector('.live-number').hidden, true);

    // Open list, then type digit '1' -> Back peels digits FIRST, list stays open; next Back peels list!
    page.press('Enter');
    assert.ok(page.screen.querySelector('.live-list'));
    page.press('1');
    assert.equal(page.screen.querySelector('.live-number').hidden, false);
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '1');
    page.press('Escape');
    assert.equal(page.screen.querySelector('.live-number').hidden, true, '1st Back took digits away');
    assert.ok(page.screen.querySelector('.live-list'), 'list stayed open after peeling digits');
    page.press('Escape');
    assert.equal(page.screen.querySelector('.live-list'), null, '2nd Back closed list');
    assert.ok(page.screen.querySelector('.player.is-live'), 'still in player');

    // Type '1', '2' (a number of another kind: general, while currently in sport) + OK goes there at once in nl/all!
    page.press('1');
    page.press('2');
    await waitUntil(() => page.screen.querySelector('.live-number-name').textContent === 'General Twelve');
    page.press('Enter');
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'General Twelve');
    assert.deepEqual(takeOn(), { list: 'nl', kind: 'all', index: 1, id: 'ch-gen-12' });

    // Type radio number '800' and wait 1.5 s -> switches automatically to nl/radio!
    page.press('8');
    page.press('0');
    page.press('0');
    await waitUntil(() => page.screen.querySelector('.live-number-name').textContent === 'Radio Eight');
    t.mock.timers.tick(1500);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Radio Eight');
    assert.ok(page.screen.querySelector('.live-cover').classList.contains('is-radio'));
    assert.deepEqual(takeOn(), { list: 'nl', kind: 'radio', index: 0, id: 'ch-rad-800' });
    await waitUntil(() => bridge.calls.some((c) => c.method === 'load' && c.source.title === 'Radio Eight'));
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(900); // radio drops its channel number 800 ms after playing
    assert.equal(page.screen.querySelector('.live-number').hidden, true);

    // Type unknown number '9999' -> says "No channel 9999", clears after 1.5 s + 1.5 s, stays on Radio Eight!
    page.press('9');
    page.press('9');
    page.press('9');
    page.press('9');
    await waitUntil(() => page.screen.querySelector('.live-number-name').textContent === 'No channel 9999');
    t.mock.timers.tick(1500);
    assert.equal(page.screen.querySelector('.live-number').hidden, false);
    t.mock.timers.tick(1500);
    assert.equal(page.screen.querySelector('.live-number').hidden, true);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Radio Eight');

    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('channel keys (ChannelUp, ChannelDown, Samsung 427/428/10073, bridge next/previous/stop)', async () => {
  const { page, bridge } = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  const name = () => page.screen.querySelector('.live-bar-name').textContent;
  assert.equal(name(), 'Beacon One');

  page.down('ChannelUp');
  assert.equal(name(), 'Ink Network');
  page.down('ChannelDown');
  assert.equal(name(), 'Beacon One');

  // Samsung keyCodes: 427 = channelUp, 428 = channelDown, 10073 = channelList.
  page.down('', { keyCode: 427 });
  assert.equal(name(), 'Ink Network');
  page.down('', { keyCode: 428 });
  assert.equal(name(), 'Beacon One');
  page.down('', { keyCode: 10073 });
  assert.ok(page.screen.querySelector('.live-list'), 'Samsung 10073 opens channel list');
  page.down('', { keyCode: 10073 });
  assert.equal(page.screen.querySelector('.live-list'), null, 'Samsung 10073 toggles list closed');

  // Shell bridge media keys: next, previous, stop.
  bridge.emit('key', { action: 'next' });
  assert.equal(name(), 'Ink Network');
  bridge.emit('key', { action: 'previous' });
  assert.equal(name(), 'Beacon One');
  bridge.emit('key', { action: 'stop' });
  assert.equal(page.screen.querySelector('.player'), null, 'stop leaves player');
});

test('press before place is known is remembered (sum of presses); stepping to unloaded card holds last known until arrival; fallback & nowhere', async () => {
  let releaseOpen;
  const openHeld = new Promise((r) => { releaseOpen = r; });
  svc.state.lineWait = async (q) => {
    if (q.at === 'ch-nl-1') await openHeld;
  };

  // Cold open via #/channel/ch-nl-1 without preloading the line.
  const { page } = await openChannel({
    channel: 'ch-nl-1',
    line: null,
    view: 'tv',
    preloadLine: false,
  });

  // Press +1, +1, -1 (sum = +1) BEFORE line.open({ at: 'ch-nl-1' }) returns!
  page.press('ArrowUp');
  page.press('ArrowUp');
  page.press('ArrowDown');
  assert.notEqual(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network', 'waits until place is known');

  releaseOpen();
  await waitUntil(() => page.screen.querySelector('.live-bar-name').textContent === 'Ink Network');
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'all', index: 1, id: 'ch-dark-logo' });
  page.press('Escape');

  // Stepping onto an unloaded card: count goes on, last known stays, arrives -> put on!
  forgetLines();
  let releaseFar;
  const farHeld = new Promise((r) => { releaseFar = r; });
  svc.state.lineWait = async (q) => {
    if (Number(q.from) >= 120) await farHeld;
  };
  const stepPage = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
    preloadLine: false,
  });
  const line = lineOf('nl', 'all', 'maple-nora');
  await waitUntil(() => stepPage.page.screen.querySelector('.live-bar-num').textContent === '1');
  // Step down twice past 0 -> index total-1 (unloaded while farHeld) -> index total-2 (count goes on!).
  stepPage.page.press('ArrowDown');
  stepPage.page.press('ArrowDown');
  assert.equal(stepPage.page.screen.querySelector('.live-bar-name').textContent, 'Beacon One', 'last known stays until card comes');
  assert.equal(stepPage.page.screen.querySelector('.live-number-big').textContent, '1');
  releaseFar();
  await waitUntil(() => stepPage.page.screen.querySelector('.live-bar-name').textContent !== 'Beacon One');
  const expected = line.at(line.total - 2);
  assert.equal(stepPage.page.screen.querySelector('.live-bar-name').textContent, expected.name);
  assert.equal(stepPage.page.screen.querySelector('.live-number-big').textContent, String(expected.number));
  stepPage.page.press('Escape');

  // Channel missing from route.line -> tries lineOfChannel(channel) once and succeeds!
  svc.state.lineWait = null;
  forgetLines();
  takeOn();
  const fb = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'sport' },
    view: 'tv',
    preloadLine: false,
  });
  await waitUntil(() => fb.page.screen.querySelector('.live-bar-num').textContent === '1');
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'all', index: 0, id: 'ch-nl-1' });
  fb.page.press('ArrowUp');
  assert.equal(fb.page.screen.querySelector('.live-bar-name').textContent, 'Ink Network');
  fb.page.press('Escape');

  // Channel nowhere -> next and previous do nothing without crashing.
  forgetLines();
  const ghost = await openChannel({
    channel: 'ch-ghost',
    line: null,
    view: 'tv',
    preloadLine: false,
  });
  await waitUntil(() => svc.state.lineAsks.some((a) => a.at === 'ch-ghost'));
  await waitMs(40);
  ghost.page.press('ArrowUp');
  ghost.page.press('ArrowDown');
  assert.ok(ghost.page.screen.querySelector('.player.is-live'));
  ghost.page.press('Escape');
});

test('reload restores the current channel and line from saved session', async () => {
  const first = await openChannel({
    channel: 'ch-dead-first',
    line: { list: 'nl', kind: 'sport' },
    view: 'desktop',
  });
  await waitUntil(() => first.page.screen.querySelector('.live-bar-name').textContent === 'Arena Sport 1');
  first.page.press('ArrowUp'); // Broken Arena 2 (index 1 in nl/sport)
  assert.equal(first.page.screen.querySelector('.live-bar-name').textContent, 'Broken Arena 2');
  const keptId = () => JSON.parse(first.page.stored.get('couch-session')).stack.at(-1).route.channel;
  await waitUntil(() => keptId() !== 'ch-dead-first');

  // Simulate full browser reload on desktop using the saved localStorage entries!
  const kept = new Map(first.page.stored);
  forgetLines();
  const reloadBridge = createFakeBridge({ platform: 'web' });
  const reloaded = install({ url: `${svc.origin}/?view=desktop`, couchPlayer: reloadBridge });
  for (const [k, v] of kept) reloaded.stored.set(k, v);
  await import(`../site/js/main.js?lp-reload=${run++}`);
  await waitUntil(() => reloaded.screen.querySelector('.player.is-live'));
  await waitUntil(() => reloaded.screen.querySelector('.live-bar-name').textContent === 'Broken Arena 2');
  // Next/previous still steps inside nl/sport!
  reloaded.press('ArrowUp');
  await waitUntil(() => reloaded.screen.querySelector('.live-bar-name').textContent === 'Trackside Three');
  // Reload restores current channel & line from saved session.
  reloaded.press('Escape');
});

test('desktop digits, "mine" country lookup, legacy service without lists, and demo mode 600 ms move', async (t) => {
  // Desktop digits + "mine" looks up numbers in the channel's country.
  const desk = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'mine', kind: 'all' },
    view: 'desktop',
  });
  await waitUntil(() => desk.page.screen.querySelector('.live-bar-name').textContent === 'Beacon One');
  desk.page.press('3');
  await waitUntil(() => desk.page.screen.querySelector('.live-number-name').textContent === 'Plain Wave');
  desk.page.press('Enter');
  assert.equal(desk.page.screen.querySelector('.live-bar-name').textContent, 'Plain Wave');
  assert.deepEqual(takeOn(), { list: 'nl', kind: 'all', index: 2, id: 'ch-no-logo' });
  desk.page.press('Escape');

  // Service without `lists` capability works through the same live-data.js lines!
  svc.state.can = svc.state.can.filter((c) => c !== 'lists');
  forgetLines();
  const legacy = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
    preloadLine: false,
  });
  await waitUntil(() => legacy.page.screen.querySelector('.live-bar-name').textContent === 'Beacon One');
  legacy.page.press('ArrowUp');
  assert.equal(legacy.page.screen.querySelector('.live-bar-name').textContent, 'Ink Network');
  legacy.page.press('Escape');

  // Demo mode (?demo=1): video "moves" 600 ms after opening -> cover fades in 300 ms, number leaves 800 ms after that, bar leaves 4000 ms after moving.
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  try {
    const demoPage = install({ url: 'http://127.0.0.1/?demo=1&view=tv&profile=alex&find=0#/channel/track-two' });
    await import(`../site/js/main.js?lp-demo=${run++}`);
    await flushMicrotasks();
    const player = demoPage.screen.querySelector('.player.is-live');
    assert.ok(player);
    assert.equal(player.querySelector('.live-cover').hidden, false);
    assert.equal(player.querySelector('.live-number').hidden, false);
    t.mock.timers.tick(599);
    assert.equal(player.querySelector('.live-cover').hidden, false, 'cover stays until 600 ms demo move');
    t.mock.timers.tick(1); // 600 ms: video moves!
    t.mock.timers.tick(300); // cover fades away
    assert.equal(player.querySelector('.live-cover').hidden, true, 'cover hidden after 300 ms fade');
    assert.equal(player.querySelector('.live-number').hidden, false, 'number stays 800 ms longer');
    t.mock.timers.tick(800);
    assert.equal(player.querySelector('.live-number').hidden, true, 'number gone 800 ms after fade');
    assert.equal(player.classList.contains('is-bar-hidden'), false, 'bar still visible until 4 s after move');
    t.mock.timers.tick(2900); // total 4000 ms since move
    assert.equal(player.classList.contains('is-bar-hidden'), true, 'bar gone 4 s after move');
    demoPage.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('live-player.css obeys Chromium 56 TV rules and has no inline styles or forbidden CSS in TV view', () => {
  const css = readFileSync(new URL('../site/css/live-player.css', import.meta.url), 'utf8');
  const lines = css.split('\n');
  for (const line of lines) {
    if (!line.startsWith('.tv ') && !line.startsWith('.live-') && !line.startsWith('.player')) continue;
    assert.ok(!/\bdisplay:\s*grid\b/.test(line), `no grid: ${line}`);
    assert.ok(!/\baspect-ratio\b/.test(line), `no aspect-ratio: ${line}`);
    assert.ok(!/:is\(|:where\(|:has\(|:focus-within|:focus-visible/.test(line), `no modern pseudo: ${line}`);
    assert.ok(!/\bbackdrop-filter\b/.test(line), `no backdrop-filter: ${line}`);
    assert.ok(!/\binset\s*:/.test(line), `no inset shorthand: ${line}`);
    assert.ok(!/\bgap\s*:/.test(line), `no flex gap: ${line}`);
    assert.ok(!/\bbrgb\(|rgb\(\d+\s+\d+\s+\d+\s*\//.test(line), `use rgba() for Chromium 56: ${line}`);
    assert.ok(!/\bbox-shadow\b/.test(line), `no shadows: ${line}`);
    if (line.startsWith('.tv ')) {
      for (const [, size] of line.matchAll(/font-size:\s*([\d.]+)px/g)) {
        assert.ok(Number(size) >= 28, `.tv font >= 28px: ${line}`);
      }
    }
  }
  const js = readFileSync(new URL('../site/js/live-player.js', import.meta.url), 'utf8');
  assert.doesNotMatch(js, /\.finally\s*\(/, 'no Promise.finally');
  assert.doesNotMatch(js, /\.replaceAll\s*\(/, 'no replaceAll');
});

test('late messages from the previous channel do not drop the cover, skip the first source, flash an error, or start the timeout early', async (t) => {
  svc.state.lineChannels = [
    { id: 'ch-prev', name: 'Previous Two', country: 'NL', kind: 'general', number: 1, logo: 'live-bright.png', picture: true, sources: 2, now: null, next: null },
    { id: 'ch-next', name: 'Next One', country: 'NL', kind: 'general', number: 2, logo: 'live-bright.png', picture: true, sources: 1, now: null, next: null },
    { id: 'ch-two', name: 'Two Sources', country: 'NL', kind: 'general', number: 3, logo: 'live-bright.png', picture: true, sources: 2, now: null, next: null },
  ];
  const { page, bridge } = await openChannel({
    channel: 'ch-prev',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  bridge.emit('state', { state: 'playing' });
  await waitMs(20);

  let holdPlay = null;
  let releasePlay = null;
  const origFetch = globalThis.fetch;
  globalThis.fetch = (url, ...rest) => {
    const p = origFetch(url, ...rest);
    if (holdPlay && String(url).includes('/play')) {
      const gate = holdPlay;
      return gate.then(() => p);
    }
    return p;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    // Zap from 2-source ch-prev to 1-source ch-next: during the 400 ms dwell, late events from ch-prev must be ignored.
    svc.state.livePlays.length = 0;
    const loadsBefore = bridge.calls.filter((c) => c.method === 'load').length;
    page.press('ArrowUp');
    t.mock.timers.tick(50);
    bridge.emit('state', { state: 'playing' });
    bridge.emit('state', { state: 'paused' });
    bridge.emit('state', { state: 'buffering' });
    bridge.emit('error', { code: 'LATE_PREV_ERR' });
    bridge.emit('ended');
    await flushMicrotasks(20);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false, 'late playing did not drop the new channel cover');
    assert.equal(page.screen.querySelector('.live-play').hidden, true, 'late paused did not show play button');
    assert.equal(page.screen.querySelector('.live-error').hidden, true, 'late error did not flash error on screen');
    assert.equal(svc.state.livePlays.length, 0, 'late error did not skip straight to source 1 using stale source count');

    // Now zap to ch-two (2 sources) and hold /play for > 10 s: late events are still ignored and the 10 s start timeout waits for loadInPlayer().
    holdPlay = new Promise((r) => { releasePlay = r; });
    page.press('ArrowUp');
    t.mock.timers.tick(400);
    await waitUntil(() => svc.state.livePlays.length === 1);
    assert.equal(svc.state.livePlays[0].channelId, 'ch-two');
    assert.equal(svc.state.livePlays[0].source, 0);

    // While /play has not answered yet, even 11 seconds later, timeout must NOT fire and late error/playing must be ignored.
    t.mock.timers.tick(11000);
    bridge.emit('state', { state: 'playing' });
    bridge.emit('error', { code: 'LATE_DURING_PLAY' });
    await flushMicrotasks(20);
    assert.equal(page.screen.querySelector('.live-cover').hidden, false, 'cover stays while /play is still in flight');
    assert.equal(svc.state.livePlays.length, 1, 'start timeout does not fire before the address reaches the player');
    assert.equal(bridge.calls.filter((c) => c.method === 'load').length, loadsBefore);

    // Release /play -> address enters player -> NOW the 10 s timeout runs from loadInPlayer() and tries source 1!
    holdPlay = null;
    releasePlay();
    await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length === loadsBefore + 1);
    t.mock.timers.tick(9999);
    await flushMicrotasks(10);
    assert.equal(svc.state.livePlays.length, 1, 'still waiting for first picture before 10 s after load');
    t.mock.timers.tick(1);
    await waitUntil(() => svc.state.livePlays.length === 2);
    assert.equal(svc.state.livePlays[1].channelId, 'ch-two');
    assert.equal(svc.state.livePlays[1].source, 1, 'tries second source 10 s after the address was handed to the player');

    page.press('Escape');
  } finally {
    holdPlay = null;
    releasePlay?.();
    globalThis.fetch = origFetch;
    t.mock.timers.reset();
  }
});

test('picking a channel in the list, stepping to next or previous, and pressing Back all clear typed digits', async (t) => {
  const { page, bridge } = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'desktop',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_800_000_000_000 });
  try {
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1200);
    assert.equal(page.screen.querySelector('.live-number').hidden, true);

    // Open list, type '5', then click channel 2 -> digits disappear and channel 5 never yanks you away 1.5 s later.
    page.screen.querySelector('.live-bar-list-btn').click();
    page.press('5');
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '5');
    page.screen.querySelectorAll('.live-list-row').find((r) => r.dataset.channel === 'ch-dark-logo').click();
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network');
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '2', 'channel 2 number replaces typed 5');
    t.mock.timers.tick(1600);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network', 'typed 5 did not fire later');

    // Open list, type '5', then click the current channel (ch-dark-logo) -> typed digits are cancelled too.
    await waitUntil(() => bridge.calls.filter((c) => c.method === 'load').length >= 2);
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1200);
    page.screen.querySelector('.live-bar-list-btn').click();
    page.press('5');
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '5');
    page.screen.querySelectorAll('.live-list-row').find((r) => r.dataset.channel === 'ch-dark-logo').click();
    assert.equal(page.screen.querySelector('.live-number').hidden, true, 'picking current row cleared typed digits');
    t.mock.timers.tick(1600);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network');

    // Next / previous / Back all clear typed digits.
    page.press('5');
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '5');
    page.press('ArrowUp');
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Plain Wave');
    t.mock.timers.tick(1600);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Plain Wave', 'next cleared typed digits');

    page.press('5');
    page.press('ArrowDown');
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network');
    t.mock.timers.tick(1600);
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Ink Network', 'previous cleared typed digits');

    page.press('5');
    assert.equal(page.screen.querySelector('.live-number-big').textContent, '5');
    page.press('Escape');
    assert.notEqual(page.screen.querySelector('.live-number-big').textContent, '5', 'Back took typed digits away');
    assert.ok(page.screen.querySelector('.player.is-live'), 'Back stayed in player after clearing digits');

    page.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('on desktop Enter confirms typed numbers and picks from the open list even with a button focused; on TV held digits and channel-list do not repeat and held channel up/down paces like arrows', async () => {
  // Desktop: Enter goes to typed digits even when Back button has focus.
  const desk = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'desktop',
  });
  await waitUntil(() => desk.page.screen.querySelector('.live-bar-name')?.textContent === 'Beacon One');
  desk.page.screen.querySelector('.player-back').focus();
  desk.page.press('2');
  await waitUntil(() => desk.page.screen.querySelector('.live-number-name')?.textContent === 'Ink Network');
  desk.page.press('Enter');
  assert.equal(desk.page.screen.querySelector('.live-bar-name').textContent, 'Ink Network', 'Enter switched to typed channel despite focused Back button');
  assert.ok(desk.page.screen.querySelector('.player.is-live'), 'focused Back button was not triggered');

  // Desktop: Enter picks the highlighted row in the open list even when a player button has focus.
  desk.page.screen.querySelector('.live-bar-list-btn').click();
  assert.ok(desk.page.screen.querySelector('.live-list'));
  desk.page.press('ArrowDown'); // highlight channel 3 (Plain Wave)
  desk.page.screen.querySelector('.player-back').focus();
  desk.page.press('Enter');
  assert.equal(desk.page.screen.querySelector('.live-list'), null, 'Enter picked from the open list despite focused Back button');
  assert.equal(desk.page.screen.querySelector('.live-bar-name').textContent, 'Plain Wave');
  desk.page.press('Escape');

  // TV: held digit counts once; held Samsung Channel List stays open; held ChannelUp paces at REPEAT_MS (85 ms).
  const tv = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  await waitUntil(() => tv.page.screen.querySelector('.live-bar-name')?.textContent === 'Beacon One');
  for (let i = 0; i < 4; i++) {
    tv.page.window.fire('keydown', { key: '1', repeat: i > 0, timeStamp: 100 + i * 40 });
  }
  assert.equal(tv.page.screen.querySelector('.live-number-big').textContent, '1', 'held digit counts once per press');
  tv.page.press('Escape');

  tv.page.window.fire('keydown', { key: 'Unidentified', keyCode: 10073, repeat: false, timeStamp: 300 });
  assert.ok(tv.page.screen.querySelector('.live-list'), 'Channel List key opens list');
  tv.page.window.fire('keydown', { key: 'Unidentified', keyCode: 10073, repeat: true, timeStamp: 340 });
  assert.ok(tv.page.screen.querySelector('.live-list'), 'held Channel List key does not flicker closed');
  tv.page.press('Escape');

  // Held ChannelUp at 40 ms repeat events: only steps when >= 85 ms passed (at 500, 590, 680 -> 3 steps from ch 1 to ch 4).
  const line = lineOf('nl', 'all', 'maple-nora');
  const stamps = [
    [500, false],
    [540, true],
    [580, true],
    [590, true],
    [620, true],
    [680, true],
  ];
  for (const [timeStamp, repeat] of stamps) {
    tv.page.window.fire('keydown', { key: 'ChannelUp', repeat, timeStamp });
  }
  assert.equal(tv.page.screen.querySelector('.live-bar-name').textContent, line.at(3).name, 'held ChannelUp steps at REPEAT_MS pace');
  tv.page.press('Escape');
});

test('player channel list recycles at most 20 rows across scrolling and waits 150 ms after a held key before fetching row pictures', async (t) => {
  const nowBase = 1_800_000_000_000;
  svc.state.lineChannels = Array.from({ length: 200 }, (_, i) => ({
    id: `ch-pool-${i + 1}`,
    name: `Pool Channel ${i + 1}`,
    country: 'NL',
    kind: 'general',
    number: i + 1,
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    now: { name: `Live Show ${i + 1}`, start_at: nowBase - 600000, end_at: nowBase + 1800000 },
    next: null,
  }));

  const { page, bridge } = await openChannel({
    channel: 'ch-pool-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  bridge.emit('state', { state: 'playing' });

  const origCreate = document.createElement.bind(document);
  let buttonsCreated = 0;
  const smallPics = [];
  document.createElement = (tag) => {
    const node = origCreate(tag);
    if (tag === 'button') buttonsCreated += 1;
    if (tag === 'img') {
      const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), 'src');
      Object.defineProperty(node, 'src', {
        get() { return desc.get.call(this); },
        set(v) { if (String(v).includes('-s.jpg')) smallPics.push(String(v)); desc.set.call(this, v); },
      });
    }
    return node;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    page.press('Enter');
    const list = page.screen.querySelector('.live-list');
    assert.ok(list);
    const initialRows = new Set(list.querySelectorAll('.live-list-row'));
    assert.ok(initialRows.size > 0 && initialRows.size <= 20);

    // First step (single press), then 14 rapid held steps (85 ms apart): zero new row buttons, zero new -s.jpg fetches during the hold!
    buttonsCreated = 0;
    page.press('ArrowDown');
    smallPics.length = 0;
    for (let i = 0; i < 14; i++) {
      t.mock.timers.tick(85);
      page.press('ArrowDown');
    }
    assert.equal(buttonsCreated, 0, 'scrolling recycles existing row nodes without creating new buttons');
    const mounted = list.querySelectorAll('.live-list-row');
    assert.ok(mounted.length <= 20);
    assert.ok(mounted.every((r) => initialRows.has(r)), 'every mounted row is one of the original recycled nodes');

    const focused = list.querySelector('.live-list-row.is-focus');
    assert.equal(focused.dataset.channel, 'ch-pool-16');
    assert.equal(focused.querySelector('.live-list-num').textContent, '16');
    assert.equal(focused.querySelector('.live-list-name').textContent, 'Pool Channel 16');
    assert.equal(focused.querySelector('.live-list-now').textContent, 'Live Show 16');
    assert.equal(smallPics.length, 0, 'no row pictures fetched while key is held');

    // 149 ms after last step: still waiting; at 150 ms: pictures for the visible rows arrive!
    t.mock.timers.tick(149);
    assert.equal(smallPics.length, 0, 'row pictures still waiting before 150 ms');
    t.mock.timers.tick(1);
    assert.ok(smallPics.some((u) => u.includes('ch-pool-16-s.jpg')), 'row pictures load 150 ms after the last step');

    // Clicking a recycled row picks its NEW channel, not the index it first held.
    const row16 = list.querySelectorAll('.live-list-row').find((r) => r.dataset.channel === 'ch-pool-16');
    row16.click();
    assert.equal(page.screen.querySelector('.live-bar-name').textContent, 'Pool Channel 16');
    page.press('Escape');
  } finally {
    document.createElement = origCreate;
    t.mock.timers.reset();
  }

  // Even on a very tall desktop viewport, the channel list mounts at most 20 rows.
  const tallDesk = await openChannel({
    channel: 'ch-pool-1',
    line: { list: 'nl', kind: 'all' },
    view: 'desktop',
  });
  globalThis.innerHeight = 3000;
  tallDesk.page.screen.querySelector('.live-bar-list-btn').click();
  const tallRows = tallDesk.page.screen.querySelector('.live-list').querySelectorAll('.live-list-row');
  assert.equal(tallRows.length, 20, 'at most 20 rows exist even on a tall screen');
  tallDesk.page.press('Escape');
});

test('watching a channel for a minute forgets cached "Your channels" for the next browse without changing the line being zapped through', async (t) => {
  // Part A: watching from NL forgets cached "mine" so returning to #/live and picking "mine" re-fetches with the new channel.
  const token = svc.issueToken('maple');
  const bridge = createFakeBridge({ platform: 'web' });
  const desk = install({ url: `${svc.origin}/?view=desktop&profile=maple-nora#/live/mine`, couchPlayer: bridge });
  desk.stored.set('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?lp-mine-a=${run++}`);
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 1);
  const mineBefore = lineOf('mine', 'all', 'maple-nora').total;

  desk.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'nl').click();
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').some((n) => n.dataset.channel === 'ch-dark-logo'));
  desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-dark-logo').click();
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_800_000_000_000 });
  try {
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(61000);
    await waitUntil(() => svc.state.liveWatched.some((w) => w.channelId === 'ch-dark-logo'));
    desk.press('Escape');
    await waitUntil(() => desk.screen.querySelector('.live-chips-lists'));
    const mineAsksBefore = svc.state.lineAsks.filter((a) => a.list === 'mine').length;
    desk.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'mine').click();
    await waitUntil(() => svc.state.lineAsks.filter((a) => a.list === 'mine').length > mineAsksBefore);
    await waitUntil(() => lineOf('mine', 'all', 'maple-nora').total > mineBefore);
    assert.ok(lineOf('mine', 'all', 'maple-nora').indexOf('ch-dark-logo') >= 0, 'newly watched channel appears in Your channels');
  } finally {
    t.mock.timers.reset();
  }

  // Part B: when zapping through "mine" itself, watching for a minute does NOT alter the line under the thumb until the player closes.
  forgetLines();
  const mineBridge = createFakeBridge({ platform: 'tizen' });
  const { page: minePage } = await openChannel({
    channel: 'ch-nl-1',
    line: { list: 'mine', kind: 'all' },
    view: 'tv',
    bridge: mineBridge,
  });
  await waitUntil(() => mineBridge.calls.some((c) => c.method === 'load'));
  const activeMine = lineOf('mine', 'all', 'maple-nora');
  const secondBefore = activeMine.at(1);
  assert.ok(secondBefore, 'mine has at least two channels');

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_800_000_000_000 });
  try {
    mineBridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(61000);
    await waitUntil(() => svc.state.liveWatched.some((w) => w.channelId === 'ch-nl-1'));
    // Cache entry for "mine" is now forgotten for future browses...
    assert.equal(lineOf('mine', 'all', 'maple-nora').total, null, 'cached mine line was forgotten for next browse');
    // ...yet zapping inside the still-open player continues through the unchanged line!
    minePage.press('ArrowUp');
    assert.equal(minePage.screen.querySelector('.live-bar-name').textContent, secondBefore.name, 'active mine line did not shift under thumb');
    minePage.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

test('zapping sends /play first, writes the place down after the answer (or 1 s later), then warms the next two in that direction; presses only load the landing picture after 150 ms', async (t) => {
  svc.state.lineChannels = Array.from({ length: 20 }, (_, i) => ({
    id: `ch-ord-${i + 1}`,
    name: `Order ${i + 1}`,
    country: 'NL',
    kind: 'general',
    number: i + 1,
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    now: null,
    next: null,
  }));
  const { page, bridge } = await openChannel({
    channel: 'ch-ord-1',
    line: { list: 'nl', kind: 'all' },
    view: 'tv',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));
  bridge.emit('state', { state: 'playing' });
  await waitMs(20);

  const events = [];
  let playGate = null;
  let releasePlay = null;
  const origSet = localStorage.setItem.bind(localStorage);
  localStorage.setItem = (k, v) => {
    if (k === 'couch-session') events.push(`ls:${k}`);
    return origSet(k, v);
  };
  const origFetch = globalThis.fetch;
  globalThis.fetch = (url, ...rest) => {
    const s = String(url);
    if (s.includes('/play')) {
      events.push(`fetch:${s}`);
      const p = origFetch(url, ...rest);
      const gate = playGate;
      const done = (gate ? gate.then(() => p) : p).then((res) => {
        events.push(`answer:${s}`);
        return res;
      });
      return done;
    }
    return origFetch(url, ...rest);
  };
  const origCreate = document.createElement.bind(document);
  const largePics = [];
  document.createElement = (tag) => {
    const node = origCreate(tag);
    if (tag === 'img') {
      const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), 'src');
      Object.defineProperty(node, 'src', {
        get() { return desc.get.call(this); },
        set(v) {
          const s = String(v);
          if (s.includes('-l.jpg')) {
            largePics.push(s);
            events.push(`img:${s}`);
          }
          desc.set.call(this, v);
        },
      });
    }
    return node;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    // 3 presses at 250 ms intervals (between 150 ms and 400 ms): only the landing channel's picture loads, NEVER ahead stills or storage!
    page.press('ArrowUp'); // ch-ord-2
    assert.equal(largePics.length, 0, 'uncached landing picture waits 150 ms');
    t.mock.timers.tick(150);
    assert.equal(largePics.length, 1, 'only landing channel picture loads at 150 ms');
    assert.ok(largePics[0].includes('ch-ord-2-l.jpg'));
    t.mock.timers.tick(100);
    page.press('ArrowUp'); // ch-ord-3
    t.mock.timers.tick(250);
    page.press('ArrowUp'); // ch-ord-4
    assert.equal(largePics.length, 2, 'normal-pace pressing never floods 6-9 ahead stills before /play');
    assert.equal(events.some((e) => e.startsWith('ls:')), false, 'nothing written to localStorage while still pressing');
    assert.equal(events.some((e) => e.startsWith('fetch:')), false, 'no /play sent before standing still 400 ms');

    // Now stand still 400 ms with /play held on a gate: /play goes out first, then answer -> localStorage -> +1 & +2 stills!
    events.length = 0;
    t.mock.timers.tick(150); // ch-ord-4 landing picture loads at 150 ms
    assert.ok(events.some((e) => e.includes('ch-ord-4-l.jpg')));
    events.length = 0;
    playGate = new Promise((r) => { releasePlay = r; });
    t.mock.timers.tick(250); // 400 ms total dwell
    await flushMicrotasks(10);
    assert.equal(events.length, 1, 'at 400 ms, only /play goes out first');
    assert.ok(events[0].startsWith('fetch:') && events[0].includes('ch-ord-4/play'));

    playGate = null;
    releasePlay();
    await waitUntil(() => events.some((e) => e.includes('ch-ord-6-l.jpg')));
    const fetchIdx = events.findIndex((e) => e.startsWith('fetch:') && e.includes('ch-ord-4/play'));
    const ansIdx = events.findIndex((e) => e.startsWith('answer:') && e.includes('ch-ord-4/play'));
    const lsIdx = events.findIndex((e) => e === 'ls:couch-session');
    const warm1Idx = events.findIndex((e) => e.includes('ch-ord-5-l.jpg'));
    const warm2Idx = events.findIndex((e) => e.includes('ch-ord-6-l.jpg'));
    assert.ok(fetchIdx >= 0 && ansIdx > fetchIdx && lsIdx > ansIdx && warm1Idx > lsIdx && warm2Idx > lsIdx,
      `real order must be /play -> answer -> localStorage -> +1/+2 stills, got: ${events.join(', ')}`);

    // If /play does not answer within 1 s, place is written down at 1 s and +1/+2 warm then (and not duplicated when /play answers later).
    page.press('ArrowUp'); // ch-ord-5
    page.press('ArrowUp'); // ch-ord-6
    page.press('ArrowUp'); // ch-ord-7 (so ch-ord-8 and ch-ord-9 are not warmed yet)
    t.mock.timers.tick(150);
    events.length = 0;
    playGate = new Promise((r) => { releasePlay = r; });
    t.mock.timers.tick(250); // 400 ms dwell -> /play sent
    await flushMicrotasks(10);
    assert.equal(events.length, 1);
    t.mock.timers.tick(999);
    assert.equal(events.length, 1, 'waits full 1 s before fallback keep + warm');
    t.mock.timers.tick(1); // 1000 ms after /play
    const lsFallback = events.findIndex((e) => e === 'ls:couch-session');
    const warmFallback1 = events.findIndex((e) => e.includes('ch-ord-8-l.jpg'));
    const warmFallback2 = events.findIndex((e) => e.includes('ch-ord-9-l.jpg'));
    assert.ok(lsFallback > 0 && warmFallback1 > lsFallback && warmFallback2 > lsFallback,
      `1 s fallback must write place then warm +1/+2, got: ${events.join(', ')}`);
    const lsCountBeforeAnswer = events.filter((e) => e === 'ls:couch-session').length;
    playGate = null;
    releasePlay();
    await waitUntil(() => events.some((e) => e.startsWith('answer:')));
    await flushMicrotasks(15);
    assert.equal(events.filter((e) => e === 'ls:couch-session').length, lsCountBeforeAnswer, 'late answer does not write place twice');

    page.press('Escape');
  } finally {
    playGate = null;
    releasePlay?.();
    localStorage.setItem = origSet;
    globalThis.fetch = origFetch;
    document.createElement = origCreate;
    t.mock.timers.reset();
  }
});

test('cover stops renewing neighbour pictures while paused, buffering, or hidden, and recognises loaded pictures when img.src is an absolute URL', async (t) => {
  svc.state.lineChannels = Array.from({ length: 10 }, (_, i) => ({
    id: `ch-vis-${i + 1}`,
    name: `Visible ${i + 1}`,
    country: 'NL',
    kind: 'general',
    number: i + 1,
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    now: null,
    next: null,
  }));
  const { page, bridge } = await openChannel({
    channel: 'ch-vis-2',
    line: { list: 'nl', kind: 'all' },
    view: 'desktop',
  });
  await waitUntil(() => bridge.calls.some((c) => c.method === 'load'));

  const origCreate = document.createElement.bind(document);
  const largeSrcs = [];
  document.createElement = (tag) => {
    const node = origCreate(tag);
    if (tag === 'img') {
      const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), 'src');
      Object.defineProperty(node, 'src', {
        get() { return desc.get.call(this); },
        set(v) { if (String(v).includes('-l.jpg')) largeSrcs.push(String(v)); desc.set.call(this, v); },
      });
    }
    return node;
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    // Playing & visible: warms neighbours at 1.5 s.
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1500);
    assert.equal(largeSrcs.length, 2);

    // Paused (even while page stays visible): zero neighbour renewals over 3 minutes.
    largeSrcs.length = 0;
    bridge.emit('state', { state: 'paused' });
    t.mock.timers.tick(180000);
    assert.equal(largeSrcs.length, 0, 'no neighbour renewal while paused');

    // Resumed playing: resumes warming; buffering stops it again.
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1500);
    assert.equal(largeSrcs.length, 2, 'resumes warming once playing again');
    largeSrcs.length = 0;
    bridge.emit('state', { state: 'buffering' });
    t.mock.timers.tick(180000);
    assert.equal(largeSrcs.length, 0, 'no neighbour renewal while buffering');

    // Playing while page becomes hidden (with visibilitychange): zero renewals, then resumes when visible again.
    bridge.emit('state', { state: 'playing' });
    t.mock.timers.tick(1500);
    largeSrcs.length = 0;
    document.visibilityState = 'hidden';
    document.fire('visibilitychange');
    t.mock.timers.tick(180000);
    assert.equal(largeSrcs.length, 0, 'no neighbour renewal while hidden');
    document.visibilityState = 'visible';
    document.fire('visibilitychange');
    t.mock.timers.tick(1500);
    assert.equal(largeSrcs.length, 2, 'resumes neighbour renewal when page becomes visible again');

    // Even if visibilityState flips to hidden without visibilitychange firing, interval skips renewal.
    largeSrcs.length = 0;
    document.visibilityState = 'hidden';
    t.mock.timers.tick(180000);
    assert.equal(largeSrcs.length, 0, 'skips interval renewal when visibilityState is hidden');
    document.visibilityState = 'visible';

    // Real-browser absolute img.src vs relative getAttribute('src'): LiveCover still recognises the loaded still.
    document.createElement = origCreate;
    const { LiveCover } = await import('../site/js/live-player.js');
    const { BigNumber } = await import('../site/js/live-number.js');
    const cover = new LiveCover({ number: new BigNumber({ find: async () => null, go: () => {} }) });
    const c = lineOf('nl', 'all', 'maple-nora').at(0);
    cover.show(c);
    const img = cover.pic.querySelector('.live-still');
    const relUrl = img.getAttribute('src');
    Object.defineProperty(img, 'src', { get: () => `https://couch.home${relUrl}` });
    img.fire('load');
    assert.equal(cover.isLoaded(relUrl), true, 'recognises already-loaded picture using getAttribute("src")');
    cover.destroy();

    page.press('Escape');
  } finally {
    document.visibilityState = 'visible';
    document.createElement = origCreate;
    t.mock.timers.reset();
  }
});
