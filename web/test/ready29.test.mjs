// A film that stops in the middle: the same file again at the same second, then another one that is ready, and never a
// download by itself. And somebody who does wait for a download always has a way out when there is one.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { diary } from '../site/js/diary.js';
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
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
    load(source) { calls.push({ method: 'load', source }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    play() {}, pause() {}, stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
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
  startAnew();
});

function startAnew() {
  svc.state.resetMutable();
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once'];
}

const LENGTH = 6700;
const AT = 2280; // the 38th minute
const THREE = [['best', 'full_hd', true], ['small', 'hd', true], ['far', '4k', false]];
const nameOf = (source) => source.url.split('/').pop().replace(/\.\w+$/, '');
const played = (player) => player.loads().map(nameOf);
const away = (page) => page.screen.querySelector('.away-bar')?.textContent ?? '';

// A film that is on, in the 38th minute.
async function watching(versions = THREE, { view = 'phone', title = 'movie-2004', hasBegun = true } = {}) {
  svc.state.versions = versions;
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora#/play/${title}`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?ready=${run++}`);
  await waitUntil(() => player.loads().length === 1, 'the film');
  if (hasBegun) goesOn(player);
  return { page, player };
}

function goesOn(player, at = AT) {
  player.emit('time', { currentTime: at, duration: LENGTH });
  player.emit('state', { state: 'playing' });
}

// Runs `count` seconds of the clock of the page, with room for answers of the service in between.
async function seconds(t, count, each = () => {}) {
  for (let i = 0; i < count; i += 1) {
    t.mock.timers.tick(1000);
    each(i + 1);
    await waitMs(4);
  }
}
const freeze = (t) => t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });

test('whatever breaks in the middle of a film: the same file first, at the same second, then another one that is ready', async () => {
  for (const code of ['ERROR_CODE_PARSING_CONTAINER_MALFORMED', 'ERROR_CODE_IO_NETWORK_CONNECTION_FAILED', 'ERROR_CODE_DECODING_FAILED', '3']) {
    startAnew();
    const { page, player } = await watching();
    player.emit('error', { code });
    await waitUntil(() => player.loads().length === 2, `the same file after ${code}`);
    assert.deepEqual(played(player), ['best', 'best'], code);
    assert.equal(player.loads()[1].startTime, AT);
    assert.equal(svc.state.rejects.length, 0);

    // Right there again: this file does not get past that spot now.
    goesOn(player, AT + 2);
    player.emit('error', { code });
    await waitUntil(() => player.loads().length === 3, `another file after ${code}`);
    assert.deepEqual(played(player), ['best', 'best', 'small'], code);
    assert.equal(player.loads()[2].startTime, AT + 2);
    assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once]), [['best', true]], 'left out of this play only');
    assert.equal(store.broken.size, 0, 'a file that showed a picture is not wrong itself');
    page.press('Escape');
  }
});

test('two names that say nothing by themselves go into the logbook with the reason of the app, all others as they are', async () => {
  const why = 'Playback error: Loudness controller does not contain a decoder that turns six channels into two speakers';
  for (const [error, line] of [
    [{ code: 'ERROR_CODE_FAILED_RUNTIME_CHECK', message: why }, `ERROR_CODE_FAILED_RUNTIME_CHECK ${why}`],
    [{ code: 'ERROR_CODE_IO_UNSPECIFIED', message: 'SocketException: reset' }, 'ERROR_CODE_IO_UNSPECIFIED SocketException: reset'],
    [{ code: 'ERROR_CODE_IO_UNSPECIFIED' }, 'ERROR_CODE_IO_UNSPECIFIED'],
    [{ code: 'ERROR_CODE_DECODING_FAILED', message: 'Decoder failed' }, 'ERROR_CODE_DECODING_FAILED'],
    [{}, 'PLAYER_ERROR'],
  ]) {
    startAnew();
    const { page, player } = await watching();
    player.emit('error', error);
    const failures = diary.entries().filter((e) => e.kind === 'play' && e.event === 'file_failed');
    assert.equal(failures.at(-1)?.code, line);
    page.press('Escape');
  }
});

test('trouble a good while later counts as new', async () => {
  const { page, player } = await watching();
  for (let i = 1; i <= 6; i += 1) {
    goesOn(player, AT + i * 300);
    player.emit('error', { code: 'ERROR_CODE_IO_UNSPECIFIED' });
    await waitUntil(() => player.loads().length === i + 1, `the same file, time ${i}`);
  }
  assert.deepEqual(new Set(played(player)), new Set(['best']));
  assert.equal(svc.state.rejects.length, 0);
  page.press('Escape');
});

// Seen in real use: the line broke twice, was tied together at the wrong place, and an episode went from 24:10 to 40:20 by itself.
const slips = () => diary.entries().filter((e) => e.kind === 'play' && e.event === 'file_failed' && e.code === 'SLIPPED').length;

test('the app has loaded a piece from much further on: the film is opened anew where it is, before anybody sees it jump', async () => {
  for (const view of ['tv', 'phone']) {
    startAnew();
    const { page, player } = await watching(THREE, { view });
    const before = slips();
    for (let i = 1; i <= 5; i += 1) player.emit('time', { currentTime: AT + i, duration: LENGTH, filled: AT + i + 50 });
    assert.equal(player.loads().length, 1, 'less than a minute ahead is how it always is');
    player.emit('time', { currentTime: AT + 6, duration: LENGTH, filled: AT + 970 });
    await waitUntil(() => player.loads().length === 2, `${view}: opened anew`);
    assert.deepEqual(played(player), ['best', 'best']);
    assert.equal(player.loads()[1].startTime, AT + 6, 'at the second where it was');
    assert.equal(slips(), before + 1, 'and it stands in the logbook');

    // Right there again after a fresh start: the file itself has a gap, and goes on as it is.
    goesOn(player, AT + 6);
    player.emit('time', { currentTime: AT + 7, duration: LENGTH, filled: AT + 970 });
    player.emit('time', { currentTime: AT + 8, duration: LENGTH, filled: AT + 971 });
    await waitMs(60);
    assert.equal(player.loads().length, 2, `${view}: once per place`);

    // A good while later it counts as new.
    for (let i = 1; i <= 3; i += 1) player.emit('time', { currentTime: AT + 300 + i, duration: LENGTH, filled: AT + 340 });
    player.emit('time', { currentTime: AT + 304, duration: LENGTH, filled: AT + 1400 });
    await waitUntil(() => player.loads().length === 3, `${view}: opened anew once more`);
    assert.equal(svc.state.rejects.length, 0, 'the version is not to blame');
    page.press('Escape');
  }
});

test('a film on a TV that is suddenly somewhere else without anybody asking is put back, further on or back at the beginning', async (t) => {
  for (const [platform, view] of [['web', 'tv'], ['tizen', 'tv'], ['android', 'tv']]) {
    for (const wrong of [AT + 970, 3]) {
      startAnew();
      const { page, player } = await watching(THREE, { view });
      player.platform = platform;
      const now = Date.now();
      t.mock.timers.enable({ apis: ['Date'], now: now + 60000 });
      player.emit('time', { currentTime: AT + 10, duration: LENGTH });
      t.mock.timers.tick(500);
      player.emit('time', { currentTime: AT + 10.5, duration: LENGTH });
      t.mock.timers.tick(500);
      player.emit('time', { currentTime: wrong, duration: LENGTH });
      t.mock.timers.reset();
      await waitUntil(() => player.loads().length === 2, `${platform} ${view}: put back from ${wrong}`);
      assert.equal(player.loads()[1].startTime, AT + 10.5);
      page.press('Escape');
    }
  }
});

test('who moves a film gets where they want: from the bar, from the top bar of a phone, and after the page was asleep', async (t) => {
  // The skip of somebody at the remote; an older player tells the old place for a moment.
  const tv = await watching(THREE, { view: 'tv' });
  const now = Date.now();
  t.mock.timers.enable({ apis: ['Date'], now: now + 60000 });
  const tick = (player, at, more = {}) => { t.mock.timers.tick(500); player.emit('time', { currentTime: at, duration: LENGTH, ...more }); };
  tick(tv.player, AT + 1);
  for (let i = 0; i < 6; i += 1) tv.page.press('ArrowRight');
  assert.ok(tv.player.calls.some((c) => c.method === 'seek'), 'it was moved');
  tick(tv.player, AT + 1);
  tick(tv.player, AT + 61);
  tick(tv.player, AT + 62);
  assert.equal(tv.player.loads().length, 1);
  // The TV was asleep for an hour and the film is somewhere else now.
  t.mock.timers.tick(3600000);
  tick(tv.player, AT + 700);
  t.mock.timers.reset();
  await waitMs(40);
  assert.equal(tv.player.loads().length, 1);
  tv.page.press('Escape');

  for (const [platform, view] of [['android', 'phone'], ['web', 'phone'], ['web', 'desktop']]) {
    startAnew();
    const phone = await watching(THREE, { view });
    phone.player.platform = platform;
    t.mock.timers.enable({ apis: ['Date'], now: Date.now() + 60000 });
    tick(phone.player, AT + 1, { filled: AT + 45 });
    tick(phone.player, AT + 900, { filled: AT + 901 });
    t.mock.timers.reset();
    await waitMs(40);
    assert.equal(phone.player.loads().length, 1, `${platform} ${view}: moved from a bar that is not ours, and nothing is put back`);
    phone.page.press('Escape');
  }
});

test('a film that opened slowly and still has to go to its place is left alone', async (t) => {
  const { page, player } = await watching(THREE, { view: 'tv', title: 'movie-2003', hasBegun: false });
  t.mock.timers.enable({ apis: ['Date'], now: Date.now() + 25000 });
  player.emit('state', { state: 'playing' });
  player.emit('time', { currentTime: 0, duration: LENGTH });
  const place = player.calls.find((c) => c.method === 'seek')?.seconds;
  assert.ok(place > 1000, 'an older app starts at the beginning and is sent to the place');
  for (const at of [0.4, 0.8, place, place + 0.4, place + 0.8]) { t.mock.timers.tick(400); player.emit('time', { currentTime: at, duration: LENGTH }); }
  t.mock.timers.reset();
  await waitMs(60);
  assert.equal(player.loads().length, 1, 'and that is no jump by itself');
  page.press('Escape');
});

test('a film that only loads and gets nothing in goes on with another version by itself', async (t) => {
  const { page, player } = await watching();
  freeze(t);
  player.state.filled = AT + 1;
  player.emit('state', { state: 'buffering' });
  await seconds(t, 9);
  assert.deepEqual(played(player), ['best'], 'a short pause is nothing');
  await seconds(t, 2);
  t.mock.timers.reset();
  await waitUntil(() => player.loads().length === 2, 'another version');
  assert.deepEqual(played(player), ['best', 'small']);
  assert.equal(player.loads()[1].startTime, AT);
  assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once]), [['best', true]]);
  page.press('Escape');
});

test('a player that cannot tell whether anything comes in gets longer, and so does a film somebody just moved', async (t) => {
  const { page, player } = await watching(THREE, { view: 'tv' });
  freeze(t);
  player.emit('state', { state: 'buffering' });
  await seconds(t, 14);
  assert.deepEqual(played(player), ['best']);
  await seconds(t, 2);
  await waitUntil(() => player.loads().length === 2, 'another version');
  goesOn(player);

  player.state.filled = AT + 600;
  page.press('ArrowRight');
  assert.equal(player.calls.filter((c) => c.method === 'seek').length, 1, 'moved by hand');
  player.emit('state', { state: 'buffering' });
  await seconds(t, 14);
  assert.equal(player.loads().length, 2, 'the first of a new spot takes its time');
  t.mock.timers.reset();
  page.press('Escape');
});

test('as long as something comes in it is left alone, but not forever', async (t) => {
  const { page, player } = await watching();
  freeze(t);
  player.state.filled = AT;
  player.emit('state', { state: 'buffering' });
  await seconds(t, 29, () => { player.state.filled += 0.1; });
  assert.deepEqual(played(player), ['best']);
  await seconds(t, 2, () => { player.state.filled += 0.1; });
  t.mock.timers.reset();
  await waitUntil(() => player.loads().length === 2, 'another version');
  assert.deepEqual(played(player), ['best', 'small']);
  page.press('Escape');
});

test('a film that goes on, or that somebody paused, is not touched', async (t) => {
  const { page, player } = await watching();
  freeze(t);
  player.emit('state', { state: 'buffering' });
  await seconds(t, 8);
  goesOn(player);
  await seconds(t, 40);
  player.emit('state', { state: 'buffering' });
  await seconds(t, 3);
  player.emit('state', { state: 'paused' });
  await seconds(t, 60);
  assert.deepEqual(played(player), ['best']);
  assert.equal(svc.state.rejects.length, 0);
  t.mock.timers.reset();
  page.press('Escape');
});

test('what stood still may still win while another one is asked for', async (t) => {
  svc.state.rejectDelayMs = 900;
  const { page, player } = await watching();
  freeze(t);
  player.state.filled = AT;
  player.emit('state', { state: 'buffering' });
  for (let i = 0; i < 20 && !svc.state.rejects.length; i += 1) await seconds(t, 1);
  assert.equal(svc.state.rejects.length, 1, 'the question for another one');
  goesOn(player, AT + 1);
  await seconds(t, 3);
  assert.deepEqual(played(player), ['best'], 'the film that plays is left alone');
  t.mock.timers.reset();
  page.press('Escape');
});

test('when nothing else is ready the same file is asked for again, and nothing is ever downloaded by itself', async (t) => {
  const { page, player } = await watching([['only', 'full_hd', true], ['far', 'full_hd', false], ['farther', '4k', false]]);
  freeze(t);
  player.state.filled = AT;
  player.emit('state', { state: 'buffering' });
  await seconds(t, 11);
  assert.deepEqual(played(player), ['only', 'only']);
  assert.equal(player.loads()[1].startTime, AT);
  goesOn(player);
  // One that breaks at once: with a breath in between, and then one plain sentence.
  for (let i = 0; i < 6; i += 1) {
    player.emit('error', { code: 'ERROR_CODE_IO_BAD_HTTP_STATUS' });
    await seconds(t, 7);
  }
  assert.ok(played(player).length >= 4 && played(player).every((name) => name === 'only'), played(player).join());
  assert.equal(svc.state.rejects.length, 0, 'the service was never asked for a download');
  assert.ok(page.screen.querySelector('.player-error'), 'in the end it says so');
  t.mock.timers.reset();
  page.press('Escape');
});

test('when the service has nothing ready after all, a film that was on goes back to what there is', async () => {
  // The page believes that "gone" is ready, the service knows better.
  const { page, player } = await watching([['best', 'full_hd', true], ['gone', 'hd', true]]);
  svc.state.pretenders = ['gone'];
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.loads().length === 2, 'the same file');
  player.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' });
  await waitUntil(() => player.loads().length === 3, 'the same file once more');
  assert.deepEqual(played(player), ['best', 'best', 'best']);
  assert.equal(svc.state.rejects.length, 1);
  assert.deepEqual(svc.state.chooses.map((c) => c.file), ['best']);
  assert.ok(!page.screen.querySelector('.wait-fetch'), 'nobody is made to wait for a download');
  page.press('Escape');
});

test('without a connection it says so, and the film goes on by itself where it was', async (t) => {
  const { page, player } = await watching();
  const { fetch: line } = globalThis;
  freeze(t);
  globalThis.fetch = () => Promise.reject(new TypeError('Failed to fetch'));
  player.emit('error', { code: 'ERROR_CODE_IO_NETWORK_CONNECTION_FAILED' });
  await seconds(t, 1);
  player.emit('error', { code: 'ERROR_CODE_IO_NETWORK_CONNECTION_FAILED' });
  await seconds(t, 30);
  assert.equal(away(page), 'Can’t reach Couch right now.');
  assert.equal(page.screen.querySelector('.player-say').textContent, '', 'it says so once');
  assert.ok(!page.screen.querySelector('.player-error'), 'nothing to press away');
  const before = player.loads().length;
  globalThis.fetch = line;
  await seconds(t, 4);
  t.mock.timers.reset();
  await waitUntil(() => player.loads().length === before + 1, 'the film again');
  assert.equal(nameOf(player.loads().at(-1)), 'best');
  assert.equal(player.loads().at(-1).startTime, AT);
  assert.equal(away(page), '', 'the word is gone when the film goes on');
  page.press('Escape');
});

test('a film whose line is dead comes back by itself behind its sentence, at the same second', async (t) => {
  const { page, player } = await watching([['best', 'full_hd', true]]);
  freeze(t);
  const gone = async () => { player.emit('error', { code: 'ERROR_CODE_IO_NETWORK_CONNECTION_FAILED' }); await seconds(t, 1); };
  for (let i = 0; i < 40 && !page.screen.querySelector('.player-error'); i += 1) {
    if (player.state.state === 'loading' || i === 0) await gone(); else await seconds(t, 1);
  }
  const sentences = () => page.screen.querySelectorAll('.player-error').length;
  assert.equal(sentences(), 1, 'it says so');

  // It keeps knocking, and the sentence with its buttons just stays there.
  for (let i = 0; i < 3; i += 1) {
    const before = player.loads().length;
    await seconds(t, 11);
    assert.equal(player.loads().length, before + 1, `knock ${i + 1}`);
    assert.equal(player.loads().at(-1).startTime, AT);
    await gone();
    assert.equal(sentences(), 1);
  }
  await seconds(t, 11);
  goesOn(player, AT + 0.4);
  await seconds(t, 1);
  assert.equal(sentences(), 0, 'the film is back');
  const loads = player.loads().length;
  await seconds(t, 25);
  assert.equal(player.loads().length, loads, 'and nothing knocks anymore');
  t.mock.timers.reset();
  page.press('Escape');
});

test('after ten minutes it stops knocking, and a film that never began does not knock at all', async (t) => {
  const { page, player } = await watching([['best', 'full_hd', true]]);
  freeze(t);
  const until = async (count) => {
    for (let i = 0; i < count; i += 1) {
      if (player.state.state === 'loading' || i === 0) player.emit('error', { code: 'ERROR_CODE_IO_UNSPECIFIED' });
      await seconds(t, 1);
    }
  };
  await until(40);
  assert.ok(page.screen.querySelector('.player-error'));
  await until(620);
  const loads = player.loads().length;
  await until(60);
  assert.equal(player.loads().length, loads, 'ten minutes is enough');
  t.mock.timers.reset();
  page.press('Escape');

  startAnew();
  svc.state.versions = [['best', 'full_hd', true]];
  const other = createPlayer();
  const again = install({ url: `${svc.origin}/?view=phone&profile=maple-nora#/play/movie-2004`, couchPlayer: other });
  again.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  await import(`../site/js/main.js?ready=${run++}`);
  await waitUntil(() => other.loads().length === 1, 'the film');
  freeze(t);
  for (let i = 0; i < 40; i += 1) {
    if (other.state.state === 'loading') { other.state.state = 'idle'; other.emit('error', { code: 'ERROR_CODE_DECODING_FAILED' }); }
    await seconds(t, 1);
  }
  const tries = other.loads().length;
  await seconds(t, 60);
  assert.equal(other.loads().length, tries, 'it says that it does not play and leaves it there');
  t.mock.timers.reset();
  again.press('Escape');
});

// Waiting for a download ---------------------------------------------------------

const waysOut = (page) => [...page.screen.querySelector('.wait-out').children].map((b) => b.textContent);

test('who waits for a download can go on at once with a version that is ready, at the same place', async () => {
  for (const view of ['phone', 'tv', 'desktop']) {
    startAnew();
    const { page, player } = await watching([['best', 'full_hd', true], ['small', 'full_hd', true], ['far', 'full_hd', false]], { view });
    const tryAnother = () => {
      page.screen.querySelector('.player-quality')?.click();
      page.screen.querySelector('.panel-try').click();
    };
    tryAnother();
    await waitUntil(() => player.loads().length === 2, `${view}: the second one`);
    goesOn(player);
    if (!page.screen.querySelector('.panel-try')) page.screen.querySelector('.player-quality')?.click();
    page.screen.querySelector('.panel-try').click();
    await waitUntil(() => page.screen.querySelector('.wait-fetch'), `${view}: waiting`);
    assert.deepEqual(waysOut(page), ['Try another one', 'Stop waiting'], view);
    if (view === 'tv') page.press('Enter'); else page.screen.querySelector('.wait-another').click();
    await waitUntil(() => player.loads().length === 3, `${view}: out of the waiting`);
    assert.deepEqual(played(player), ['best', 'small', 'best'], view);
    assert.equal(player.loads()[2].startTime, AT, 'where they were');
    assert.ok(!store.refused.has('best'), 'it is good again');
    page.press('Escape');
  }
});

test('without a version that is ready there is only waiting or stopping, and the way out appears as soon as there is one', async (t) => {
  svc.state.fetchingPlan = [
    { status: 'fetching', progress: 0.1 }, { status: 'fetching', progress: 0.2 }, { status: 'fetching', progress: 0.3, instead: 'best' }, { status: 'fetching', progress: 0.4 },
  ];
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/title/movie-2004`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  await import(`../site/js/main.js?ready=${run++}`);
  await waitUntil(() => page.screen.querySelector('.btn-main'), 'the title page');
  freeze(t);
  page.press('Enter');
  await waitUntil(() => page.screen.querySelector('.wait-fetch'), 'waiting');
  assert.deepEqual(waysOut(page), ['Stop waiting']);
  await seconds(t, 3);
  assert.deepEqual(waysOut(page), ['Stop waiting']);
  await seconds(t, 3);
  assert.deepEqual(waysOut(page), ['Try another one', 'Stop waiting']);
  assert.equal(page.screen.querySelector('.is-focus').textContent, 'Stop waiting', 'the remote stays where it was');
  await seconds(t, 3);
  assert.deepEqual(waysOut(page), ['Stop waiting']);
  t.mock.timers.reset();
  page.press('Escape');
});

// By hand -----------------------------------------------------------------------

test('"Try another one" because the film stood still says nothing about the film; without that it does', async () => {
  const { page, player } = await watching();
  const tryAnother = () => {
    if (!page.screen.querySelector('.panel-try')) page.screen.querySelector('.player-quality').click();
    page.screen.querySelector('.panel-try').click();
  };
  player.emit('state', { state: 'buffering' });
  tryAnother();
  await waitUntil(() => player.loads().length === 2, 'another one');
  assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once ?? false]), [['best', true]]);
  page.press('Escape');

  startAnew();
  const other = await watching();
  other.page.screen.querySelector('.player-quality').click();
  other.page.screen.querySelector('.panel-try').click();
  await waitUntil(() => other.player.loads().length === 2, 'another one');
  assert.deepEqual(svc.state.rejects.map((r) => [r.file, r.once ?? false]), [['best', false]]);
  other.page.press('Escape');
});

test('"Try another one" goes to what is ready in another quality before it waits for a download in this one', async () => {
  const { page, player } = await watching([['best', 'full_hd', true], ['far', 'full_hd', false], ['small', 'hd', true]]);
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelector('.panel-try').click();
  await waitUntil(() => player.loads().length === 2, 'another one');
  assert.deepEqual(played(player), ['best', 'small']);
  page.press('Escape');
});

test('a player in a browser tells how far the film is there', () => {
  const ranges = [[0, 10], [100, 140], [500, 600]];
  const video = {
    currentTime: 120, duration: 900, textTracks: [], paused: false,
    buffered: { length: ranges.length, start: (i) => ranges[i][0], end: (i) => ranges[i][1] },
    addEventListener() {}, load() {}, pause() {}, play: () => Promise.resolve(), removeAttribute() {}, canPlayType: () => '',
  };
  const root = {};
  new Function('window', readFileSync(new URL('../site/js/couch-player.js', import.meta.url), 'utf8'))(root);
  const player = root.CouchBridge.createHtml5Player(video);
  assert.equal(player.getState().filled, 140);
  ranges[1][1] = 141.5;
  assert.equal(player.getState().filled, 141.5);
});
