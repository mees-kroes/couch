// The small picture above the time line: what a film shows at the place somebody skips, drags or points to.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { resetBridge } from '../site/js/bridge.js';
import { resetLanguages } from '../site/js/language.js';
import { setLevel } from '../site/js/motion.js';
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
    play() {},
    pause() {},
    stop() { state.state = 'idle'; },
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
let asked = []; // every small picture that was asked for, as the element that waits for it

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });

beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place'];
  svc.state.scenes = (rec, file) => `${IMAGES_PREFIX}scene/${rec.playId}/${file}/`;
  resetBridge();
  resetLanguages();
  setLevel(null);
  delete globalThis.CouchAndroid;
});

// A film of 110 minutes that has played for two of them.
async function watch(view) {
  const player = createPlayer();
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora#/play/movie-2003`, couchPlayer: player });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  asked = [];
  const make = document.createElement;
  document.createElement = (tag) => {
    const node = make.call(document, tag);
    if (tag === 'img') {
      const { setAttribute } = node;
      node.setAttribute = function set(key, value) {
        if (key === 'src' && String(value).includes('/scene/')) asked.push(node);
        setAttribute.call(node, key, value);
      };
    }
    return node;
  };
  await import(`../site/js/main.js?scenes=${run++}`);
  await waitUntil(() => player.loads().length === 1, 'the film');
  player.emit('time', { currentTime: 0, duration: 6600 });
  player.emit('state', { state: 'playing' });
  player.emit('time', { currentTime: 120, duration: 6600 });
  const track = page.screen.querySelector('.player-track');
  track.offsetWidth = 1000;
  const card = page.screen.querySelector('.scene');
  card.offsetWidth = 400;
  const range = page.screen.querySelector('.player-range');
  range.getBoundingClientRect = () => ({ left: 100, top: 0, width: 1016, height: 44 });
  return { page, player, card, range, player$: page.screen.querySelector('.player') };
}

const isThere = (card) => card.classList.contains('is-there');
const wanted = () => asked.map((img) => img.getAttribute('src').split('/').at(-1));
const words = (card) => card.querySelector('.scene-time').textContent;

test('TV: skipping shows the picture of the new place above the knob, and it goes with the arrow', async () => {
  const { page, player, card, player$ } = await watch('tv');
  page.press('ArrowRight');
  assert.deepEqual(player.seeks().slice(-1), [130], 'the film goes there at once, as before');
  assert.deepEqual(wanted(), ['130.jpg']);
  assert.match(asked[0].getAttribute('src'), /\/scene\/play\d+\/[^/]+\/130\.jpg$/);
  assert.equal(isThere(card), false, 'no empty frame while the first picture is on its way');
  assert.equal(player$.classList.contains('has-scene'), false);

  asked[0].fire('load');
  assert.equal(isThere(card), true);
  assert.equal(player$.classList.contains('has-scene'), true);
  assert.equal(card.querySelector('.scene-face').firstChild, asked[0]);
  page.press('ArrowRight');
  assert.equal(words(card), '0:02:20');
  assert.equal(card.querySelector('.scene-face').firstChild, asked[0], 'the last picture stays until the next one is there');
  asked[1].fire('load');
  assert.equal(card.querySelector('.scene-face').firstChild, asked[1]);
  assert.deepEqual(wanted(), ['130.jpg', '140.jpg']);

  await waitUntil(() => !isThere(card), 'the card to go', 2500);
  assert.equal(player$.classList.contains('has-scene'), false);
  assert.equal(page.screen.querySelector('.player-jump').hidden, false, 'together with the arrow, that is fading now');
});

test('while the film still loads at its new place the card stays, and goes when the film is there', async () => {
  const { page, player, card } = await watch('tv');
  page.press('ArrowRight');
  asked[0].fire('load');
  player.emit('state', { state: 'buffering' });
  await waitUntil(() => page.screen.querySelector('.player-jump').hidden, 'the arrow to go', 2500);
  assert.equal(isThere(card), true, 'it says what is coming');
  player.emit('state', { state: 'playing' });
  assert.equal(isThere(card), false);

  player.emit('state', { state: 'buffering' });
  assert.equal(isThere(card), false, 'a film that stands still by itself does not bring it back');
  player.emit('state', { state: 'playing' });

  // The mouse on the line takes the card over: then it is not the film's any more.
  const desk = await watch('desktop');
  desk.page.press('ArrowRight');
  desk.player.emit('state', { state: 'buffering' });
  await waitUntil(() => desk.page.screen.querySelector('.player-jump').hidden, 'the arrow to go', 2500);
  assert.equal(isThere(desk.card), true);
  desk.range.fire('pointermove', { pointerType: 'mouse', clientX: 608 });
  desk.player.emit('state', { state: 'playing' });
  assert.equal(isThere(desk.card), true);
  assert.equal(words(desk.card), '0:55:00');
  desk.range.fire('pointerleave', { pointerType: 'mouse' });
  assert.equal(isThere(desk.card), false);
});

test('TV: a time the player told before it heard of the jump takes no press away', async (t) => {
  const { page, player } = await watch('tv');
  const time = () => page.screen.querySelector('.player-time').textContent;
  const tell = (currentTime) => player.emit('time', { currentTime, duration: 6600 });
  page.press('ArrowRight');
  tell(120.3);
  assert.equal(time(), '0:02:10');
  page.press('ArrowRight');
  tell(130);
  page.press('ArrowRight');
  assert.deepEqual(player.seeks().slice(-3), [130, 140, 150]);
  tell(140);
  assert.equal(time(), '0:02:30');
  tell(151);
  assert.equal(time(), '0:02:31');

  page.press('ArrowLeft');
  tell(151.2);
  assert.equal(time(), '0:02:21');
  tell(146);
  assert.equal(time(), '0:02:26', 'a player that lands beside the place is believed');

  // One that never goes along is believed as well, a moment later.
  t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
  page.press('ArrowRight');
  tell(146.2);
  assert.equal(time(), '0:02:36');
  t.mock.timers.tick(2100);
  tell(148);
  assert.equal(time(), '0:02:28');
});

test('TV: a slow picture holds nobody up, and never comes back over a newer one', async () => {
  const { page, card } = await watch('tv');
  const face = () => card.querySelector('.scene-face').firstChild;
  for (let i = 0; i < 6; i++) page.press('ArrowRight');
  assert.deepEqual(wanted(), ['130.jpg', '140.jpg', '150.jpg'], 'three on their way, and no more');
  asked[1].fire('load');
  assert.equal(face(), asked[1]);
  assert.deepEqual(wanted().slice(3), ['180.jpg'], 'the newest place next, not every one on the way');
  asked[0].fire('load');
  assert.equal(face(), asked[1], 'an older place comes too late');
  asked[3].fire('load');
  assert.equal(face(), asked[3]);
  asked[2].fire('error');
  assert.equal(face(), asked[3], 'nor does an old failure take the picture away');
  assert.equal(asked.length, 4);

  page.press('ArrowRight');
  page.press('ArrowLeft');
  assert.deepEqual(wanted().slice(4), ['190.jpg'], 'back at a place whose picture is there');
  asked[4].fire('load');
  assert.equal(face(), asked[3], 'the right picture stays');
});

test('TV: a second round of skipping never begins with the picture of the first', async () => {
  const { page, card } = await watch('tv');
  page.press('ArrowRight');
  asked[0].fire('load');
  await waitUntil(() => !isThere(card), 'the card to go', 2500);
  page.press('ArrowLeft');
  assert.equal(isThere(card), false);
  assert.deepEqual(wanted(), ['130.jpg', '120.jpg']);
  asked[1].fire('load');
  assert.equal(isThere(card), true);
});

test('TV: a picture that comes after the card went away changes nothing', async () => {
  const { page, card } = await watch('tv');
  page.press('ArrowRight');
  await waitMs(900);
  asked[0].fire('load');
  assert.equal(isThere(card), false);
  assert.equal(asked.length, 1);
});

test('TV: no picture, no card; and a service without pictures is not asked for any', async () => {
  const { page, card, player$ } = await watch('tv');
  page.press('ArrowRight');
  asked[0].fire('error');
  assert.equal(isThere(card), false);
  assert.equal(player$.classList.contains('has-scene'), false);

  svc.state.scenes = undefined;
  const without = await watch('tv');
  without.page.press('ArrowRight');
  assert.equal(asked.length, 0);
  assert.equal(isThere(without.card), false);
});

test('only our own service gives these pictures', async () => {
  for (const strange of ['https://evil.example/scene/', '//evil.example/scene/', '/img/../scene/', 7]) {
    svc.state.scenes = () => strange;
    const { page } = await watch('tv');
    page.press('ArrowRight');
    assert.equal(asked.length, 0, String(strange));
  }
});

test('the card stands above the knob and stays between the ends of the line', async () => {
  const { page, card, range } = await watch('phone');
  assert.equal(page.screen.querySelector('.player-track').contains(card), true);
  const place = () => Number(card.style.transform.match(/translate3d\((-?[\d.]+)px/)[1]);
  const drag = (at) => { range.value = String(at); range.fire('input'); };
  drag(0);
  assert.equal(place(), 0);
  drag(3300);
  assert.equal(place(), 300);
  drag(6600);
  assert.equal(place(), 600);
});

test('phone: dragging only moves the line; the film goes there when the finger lets go', async () => {
  const { page, player, card, range } = await watch('phone');
  const before = player.seeks().length;
  const time = () => page.screen.querySelector('.player-time').textContent;
  range.value = '3000';
  range.fire('input');
  assert.equal(time(), '0:50:00');
  assert.equal(isThere(card), true, 'the time is worth showing before there is a picture');
  assert.equal(words(card), '0:50:00');
  range.value = '3111';
  range.fire('input');
  assert.equal(player.seeks().length, before, 'nothing moves in the film');
  player.emit('time', { currentTime: 121, duration: 6600 });
  assert.equal(time(), '0:51:51', 'the film that plays on does not take the knob back');
  assert.equal(range.value, '3111');
  asked[0].fire('load');
  assert.deepEqual(wanted(), ['3000.jpg', '3110.jpg']);

  range.fire('change');
  assert.deepEqual(player.seeks().slice(before), [3111], 'once');
  await waitUntil(() => !isThere(card), 'the card to go', 1000);
  player.emit('time', { currentTime: 3112, duration: 6600 });
  assert.equal(time(), '0:51:52');
});

test('phone: the finger let go, and the picture stays until the film is there', async () => {
  const { player, card, range } = await watch('phone');
  const drag = (at) => { range.value = String(at); range.fire('input'); };
  drag(3000);
  asked[0].fire('load');
  range.fire('change');
  range.fire('pointerleave', { pointerType: 'touch' }); // a finger that is lifted "leaves" the line as well
  player.emit('state', { state: 'buffering' });
  await waitMs(600);
  assert.equal(isThere(card), true);
  player.emit('state', { state: 'playing' });
  assert.equal(isThere(card), false);

  // Back on the knob before that: the card is the finger's again.
  drag(3300);
  range.fire('change');
  drag(3600);
  await waitMs(600);
  assert.equal(isThere(card), true);
  assert.equal(words(card), '1:00:00');
  range.fire('change');
  await waitUntil(() => !isThere(card), 'the card to go', 1000);
});

test('phone: a finger that ends where it began lets go as well', async () => {
  const { page, player, range } = await watch('phone');
  const before = player.seeks().length;
  range.value = '3000';
  range.fire('input');
  range.fire('pointerup'); // the browser says "change" only when the value is another one than before
  assert.deepEqual(player.seeks().slice(before), [3000]);
  range.fire('change');
  assert.deepEqual(player.seeks().slice(before), [3000], 'and not twice');
  player.emit('time', { currentTime: 3001, duration: 6600 });
  assert.equal(page.screen.querySelector('.player-time').textContent, '0:50:01');
});

test('phone: the bar stays while a finger holds the knob', async (t) => {
  const { player$, range } = await watch('phone');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  range.value = '3000';
  range.fire('input');
  t.mock.timers.tick(20000);
  assert.equal(player$.classList.contains('is-quiet'), false);
  range.fire('change');
  t.mock.timers.tick(4001);
  assert.equal(player$.classList.contains('is-quiet'), true);
});

test('laptop: pointing at the line shows what is there and changes nothing', async () => {
  const { player, card, range } = await watch('desktop');
  const before = player.seeks().length;
  range.fire('pointermove', { pointerType: 'mouse', clientX: 608 }); // the middle: a knob of 16 px goes from 108 to 1108
  assert.equal(words(card), '0:55:00');
  assert.equal(isThere(card), true);
  assert.deepEqual(wanted(), ['3300.jpg']);
  range.fire('pointermove', { pointerType: 'mouse', clientX: 60 });
  assert.equal(words(card), '0:00:00');
  range.fire('pointerleave', { pointerType: 'mouse' });
  assert.equal(isThere(card), false);
  assert.equal(player.seeks().length, before);
});

test('another version of the film has pictures of its own', async () => {
  const { page, player, card } = await watch('tv');
  page.press('ArrowRight');
  asked[0].fire('load');
  const first = asked[0].getAttribute('src');
  // A file that was on gets a second chance; breaking again right away it makes room for another version.
  for (const turn of [2, 3]) {
    player.emit('error', { code: 'file_failed', message: 'x' });
    await waitUntil(() => player.loads().length === turn, `load ${turn}`);
  }
  assert.notEqual(player.loads()[2].url, player.loads()[0].url);
  player.emit('time', { currentTime: 0, duration: 6600 });
  player.emit('time', { currentTime: 130, duration: 6600 });
  player.emit('state', { state: 'playing' });
  page.press('ArrowRight');
  await waitUntil(() => asked.length > 1, 'its picture');
  const second = asked.at(-1).getAttribute('src');
  assert.notEqual(first.split('/').at(-2), second.split('/').at(-2));
  assert.equal(card.querySelector('.scene-face').firstChild, null, 'nothing of the old one stands there');
});

test('phone: skipping with a tap asks for nothing, for the card would lie over the buttons', async () => {
  const { page } = await watch('phone');
  page.screen.querySelector('.player-middle-forward').click();
  assert.equal(asked.length, 0);
  const picture = page.screen.querySelector('.player-picture');
  picture.getBoundingClientRect = () => ({ left: 0, top: 0, width: 360, height: 640 });
  picture.fire('click', { clientX: 340 });
  picture.fire('click', { clientX: 340 });
  assert.equal(page.screen.querySelector('.player-jump').hidden, false);
  assert.equal(asked.length, 0);
});

test('nothing a finger can touch lights up in the blue of the browser, the line of a film either', async () => {
  const css = await readFile(new URL('../site/css/base.css', import.meta.url), 'utf8');
  for (const kind of ['button', 'input', 'select']) {
    assert.ok([...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].some(([, who, what]) => who.split(',').some((w) => w.trim() === kind)
      && /-webkit-tap-highlight-color: transparent/.test(what)), kind);
  }
});
