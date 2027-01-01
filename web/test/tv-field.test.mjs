// Tests for tv-field.js, bridge.js onKeyboard, TV Search OSK, and TV Connect OSK.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { onKeyboard, resetBridge } from '../site/js/bridge.js';
import * as connectMod from '../site/js/connect.js';
import { resetLanguages } from '../site/js/language.js';
import { resetServiceSource } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { createTvField } from '../site/js/tv-field.js';
import { resetVoice } from '../site/js/voice.js';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 15) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeout = 3000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error('timed out waiting for condition');
}

function makeFakePlayer() {
  const listeners = new Map();
  return {
    platform: 'android',
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    emit(event, payload) {
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
  };
}

let svc;
let seq = 0;

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

async function openApp(path, { storedEntries = [], couchPlayer = undefined, android = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  if (android !== undefined) globalThis.CouchAndroid = android;
  else delete globalThis.CouchAndroid;
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null, code: '' });
  await import(`../site/js/main.js?tvfield=${seq++}`);
  await waitUntil(() => page.screen.querySelector('.tv, .phone, .desk'));
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.connectResponse = null;
  resetVoice();
  resetBridge();
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null, code: '' });
  delete globalThis.CouchAndroid;
  delete globalThis.CouchPlayer;
});

test('1. tv-field.js: box & input structure, open(), showKeyboard() after focus, composition input, done & closed once', () => {
  const page = install();
  const order = [];
  globalThis.CouchAndroid = {
    showKeyboard: () => order.push('showKeyboard'),
  };
  const texts = [];
  let doneCount = 0;
  let closedCount = 0;

  const field = createTvField({
    onText: (t) => texts.push(t),
    onDone: () => { doneCount += 1; },
    onClosed: () => { closedCount += 1; },
  });
  page.screen.append(field.box);

  // Box is div[role=button][tabindex=-1] with real input[tabindex=-1] inside
  assert.equal(field.box.tagName, 'DIV');
  assert.equal(field.box.getAttribute('role'), 'button');
  assert.equal(field.box.getAttribute('tabindex'), '-1');
  assert.equal(field.input.tagName, 'INPUT');
  assert.equal(field.input.getAttribute('tabindex'), '-1');
  assert.equal(field.box.contains(field.input), true);

  // Remote standing on box never focuses input
  field.box.focus();
  assert.equal(document.activeElement, field.box);
  assert.equal(field.isOpen, false);

  // Hook input.focus to verify showKeyboard() runs AFTER focus!
  const origFocus = field.input.focus.bind(field.input);
  field.input.focus = (...args) => { order.push('focus'); origFocus(...args); };

  // OK (click) on box calls open()
  field.box.click();
  assert.equal(field.isOpen, true);
  assert.equal(field.box.classList.contains('is-open'), true);
  assert.equal(document.activeElement, field.input);
  assert.deepEqual(order, ['focus', 'showKeyboard'], 'CouchAndroid.showKeyboard() runs after input.focus()');

  // onText fires on every input event including in the middle of a composition
  field.input.value = 'ni';
  field.input.fire('input', { isComposing: true });
  field.input.value = 'nihao';
  field.input.fire('input', { isComposing: false });
  assert.deepEqual(texts, ['ni', 'nihao']);

  // Enter -> onDone once, box no longer is-open, browser focus back on box
  let prevented = 0;
  let stopped = 0;
  field.input.fire('keydown', {
    key: 'Enter',
    preventDefault: () => { prevented += 1; },
    stopPropagation: () => { stopped += 1; },
  });
  assert.equal(doneCount, 1);
  assert.equal(closedCount, 0);
  assert.equal(prevented, 1);
  assert.equal(stopped, 1);
  assert.equal(field.isOpen, false);
  assert.equal(field.box.classList.contains('is-open'), false);
  assert.equal(document.activeElement, field.box);

  // Done or closed after already closed does nothing (once only!)
  field.input.fire('keydown', { key: 'Enter' });
  field.input.fire('keydown', { keyCode: 65385 });
  assert.equal(doneCount, 1);
  assert.equal(closedCount, 0);

  // Older app without CouchAndroid.showKeyboard works cleanly
  globalThis.CouchAndroid = {};
  field.open();
  assert.equal(field.isOpen, true);
  assert.equal(document.activeElement, field.input);

  // Samsung 65376 = done
  field.input.fire('keydown', { key: 'Unidentified', keyCode: 65376 });
  assert.equal(doneCount, 2);
  assert.equal(field.isOpen, false);
  assert.equal(document.activeElement, field.box);

  // Samsung 65385 = closed
  field.open();
  field.input.fire('keydown', { key: 'Unidentified', keyCode: 65385 });
  assert.equal(closedCount, 1);
  assert.equal(field.isOpen, false);
  assert.equal(document.activeElement, field.box);

  // Samsung 10009 (Return) = closed, prevented and stopped so nothing else runs
  field.open();
  let retPrevented = 0;
  let retStopped = 0;
  field.input.fire('keydown', {
    key: 'Unidentified',
    keyCode: 10009,
    preventDefault: () => { retPrevented += 1; },
    stopPropagation: () => { retStopped += 1; },
  });
  assert.equal(closedCount, 2);
  assert.equal(retPrevented, 1);
  assert.equal(retStopped, 1);
  assert.equal(field.isOpen, false);
  assert.equal(document.activeElement, field.box);

  // Arrow key reaching input closes field and does NOT prevent/stop propagation
  field.open();
  let arrowPrevented = 0;
  let arrowStopped = 0;
  field.input.fire('keydown', {
    key: 'ArrowDown',
    preventDefault: () => { arrowPrevented += 1; },
    stopPropagation: () => { arrowStopped += 1; },
  });
  assert.equal(closedCount, 3);
  assert.equal(arrowPrevented, 0);
  assert.equal(arrowStopped, 0);
  assert.equal(field.isOpen, false);
  assert.equal(document.activeElement, field.box);

  // Letters, digits, space, Backspace: never prevented while open
  field.open();
  for (const k of ['a', 'Z', '7', ' ', 'Backspace']) {
    let p = 0;
    field.input.fire('keydown', { key: k, preventDefault: () => { p += 1; } });
    assert.equal(p, 0, `${k} must never be prevented`);
  }
  assert.equal(field.isOpen, true);

  // Long value scrolls to the end
  field.input.scrollWidth = 900;
  field.value = 'a very long film title that overflows the field';
  assert.equal(field.input.scrollLeft, 900);

  field.destroy();
});

test('2. bridge.js onKeyboard(fn) and tv-field.js: keyboard {open:false} closes once, safe when player lacks event', () => {
  // Safe when no player or player has no on()
  install({ couchPlayer: { platform: 'web' } });
  const offNoOn = onKeyboard(() => { throw new Error('must not fire'); });
  offNoOn();
  resetBridge();

  // With player emitting keyboard events
  const player = makeFakePlayer();
  const page = install({ couchPlayer: player });
  let closed = 0;
  let done = 0;
  const field = createTvField({
    onDone: () => { done += 1; },
    onClosed: () => { closed += 1; },
  });
  page.screen.append(field.box);

  // {open: false} while closed does nothing
  player.emit('keyboard', { open: false });
  assert.equal(closed, 0);

  // Open -> {open: true} keeps open -> {open: false} closes once -> duplicate {open: false} ignored!
  field.open();
  player.emit('keyboard', { open: true });
  assert.equal(field.isOpen, true);
  assert.equal(closed, 0);

  player.emit('keyboard', { open: false });
  assert.equal(field.isOpen, false);
  assert.equal(closed, 1);
  assert.equal(document.activeElement, field.box);

  // Closed twice or done after closed: still once!
  player.emit('keyboard', { open: false });
  field.input.fire('keydown', { key: 'Enter' });
  assert.equal(closed, 1);
  assert.equal(done, 0);

  // Closed after done: still once!
  field.open();
  field.input.fire('keydown', { key: 'Enter' });
  assert.equal(done, 1);
  player.emit('keyboard', { open: false });
  assert.equal(closed, 1);

  // After destroy(), events no longer reach the field
  field.open();
  field.destroy();
  player.emit('keyboard', { open: false });
  assert.equal(closed, 1);
});

test('3. tv-field.js stuck-open recovery (no keyboard event): Enter or OK on box re-opens after 1s unchanged', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000000 });
  try {
    const page = install();
    let showCalls = 0;
    let blurCalls = 0;
    let focusCalls = 0;
    globalThis.CouchAndroid = { showKeyboard: () => { showCalls += 1; } };
    let doneCount = 0;
    const field = createTvField({ onDone: () => { doneCount += 1; } });
    page.screen.append(field.box);
    const origBlur = field.input.blur.bind(field.input);
    const origFocus = field.input.focus.bind(field.input);
    field.input.blur = () => { blurCalls += 1; origBlur(); };
    field.input.focus = (...a) => { focusCalls += 1; origFocus(...a); };

    // Open at t=0
    field.open();
    assert.equal(showCalls, 1);
    assert.equal(focusCalls, 1);

    // Wait 1000ms with unchanged text & no typing -> Enter re-opens instead of done!
    t.mock.timers.tick(1000);
    field.input.fire('keydown', { key: 'Enter' });
    assert.equal(doneCount, 0, 're-opens instead of calling onDone');
    assert.equal(field.isOpen, true);
    assert.equal(blurCalls, 1, 'blurs before re-focusing so OSK re-opens');
    assert.equal(focusCalls, 2);
    assert.equal(showCalls, 2);

    // Wait 1200ms again -> OK (click) on box also re-opens instead of done!
    t.mock.timers.tick(1200);
    field.box.click();
    assert.equal(doneCount, 0);
    assert.equal(field.isOpen, true);
    assert.equal(showCalls, 3);

    // Held Enter (repeat: true) while open is ignored
    field.input.fire('keydown', { key: 'Enter', repeat: true });
    assert.equal(doneCount, 0);
    assert.equal(field.isOpen, true);

    // Type 'a' and delete 'a' (back to unchanged ''), press Enter within 1s -> DONE!
    field.input.value = 'a';
    field.input.fire('input');
    field.input.value = '';
    field.input.fire('input');
    t.mock.timers.tick(500);
    field.input.fire('keydown', { key: 'Enter' });
    assert.equal(doneCount, 1, 'something typed within 1s -> Enter is done');
    assert.equal(field.isOpen, false);

    // Type 'dune' (changed from ''), wait 5 seconds -> Enter is STILL done!
    field.open();
    field.input.value = 'dune';
    field.input.fire('input');
    t.mock.timers.tick(5000);
    field.input.fire('keydown', { key: 'Enter' });
    assert.equal(doneCount, 2, 'changed text -> Enter is done even after >1s');
    assert.equal(field.isOpen, false);

    // Samsung 65376 is ALWAYS done, even after >1s unchanged!
    field.open();
    t.mock.timers.tick(3000);
    field.input.fire('keydown', { key: 'Unidentified', keyCode: 65376 });
    assert.equal(doneCount, 3, 'Samsung 65376 is always done');
    assert.equal(field.isOpen, false);

    field.destroy();
  } finally {
    t.mock.timers.reset();
  }
});

test('3b. Where the app tells that the keyboard is there, Enter without a new letter is done, however long it took', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000000 });
  try {
    const player = makeFakePlayer();
    const page = install({ couchPlayer: player });
    let done = 0;
    let shows = 0;
    globalThis.CouchAndroid = { showKeyboard: () => { shows += 1; } };
    const field = createTvField({ onDone: () => { done += 1; } });
    page.screen.append(field.box);
    field.value = 'dune';

    field.open();
    player.emit('keyboard', { open: true });
    t.mock.timers.tick(60000);
    field.input.fire('keydown', { key: 'Enter' });
    assert.equal(done, 1, 'the search key of the keyboard, a minute later and with nothing typed');
    assert.equal(shows, 1, 'and it did not open once more');

    // The next time it never came: then OK asks for it again.
    t.mock.timers.tick(1000);
    field.open();
    t.mock.timers.tick(1500);
    field.input.fire('keydown', { key: 'Enter' });
    assert.equal(done, 1);
    assert.equal(field.isOpen, true);
    assert.equal(shows, 3);
    field.destroy();
  } finally {
    t.mock.timers.reset();
  }
});

test('3c. The two arrows of the keyboard itself walk through the word; without a keyboard an arrow leaves the field', () => {
  const cases = [
    ['a Samsung', 'Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36 Chrome/56.0.2924.87 TV Safari/537.36', false, true],
    ['Android where the app tells that it is there', 'Mozilla/5.0 (Linux; Android 11; TV) Chrome/142', true, true],
    ['an older Android, where Back closed it and nobody told', 'Mozilla/5.0 (Linux; Android 9; TV) Chrome/120', false, false],
  ];
  for (const [name, userAgent, tells, stays] of cases) {
    const player = makeFakePlayer();
    const page = install({ couchPlayer: player });
    Object.defineProperty(globalThis, 'navigator', { value: { userAgent, language: 'en-US', languages: ['en-US'] }, configurable: true });
    resetBridge();
    let closed = 0;
    const field = createTvField({ onClosed: () => { closed += 1; } });
    page.screen.append(field.box);
    const open = () => { field.open(); if (tells) player.emit('keyboard', { open: true }); };
    for (const key of ['ArrowLeft', 'ArrowRight']) {
      open();
      const event = field.input.fire('keydown', { key });
      assert.equal(field.isOpen, stays, `${name}: ${key}`);
      assert.notEqual(event?.defaultPrevented, true, `${name}: the caret itself may move`);
    }
    closed = 0;
    open();
    field.input.fire('keydown', { key: 'ArrowDown' });
    assert.equal(field.isOpen, false, name);
    assert.equal(closed, 1, name);
    field.destroy();
  }
});

test('3d. A question of the app lay over the page: the field opens once the page has the screen back, and only then', () => {
  const player = makeFakePlayer();
  const page = install({ couchPlayer: player });
  let shows = 0;
  globalThis.CouchAndroid = { showKeyboard: () => { shows += 1; } };
  const field = createTvField();
  const other = document.createElement('div');
  page.screen.append(field.box, other);
  field.open();
  other.focus();
  page.window.fire('focus');
  assert.equal(shows, 2, 'it never came, so it is asked for again');
  assert.equal(document.activeElement, field.input);

  page.window.fire('focus');
  assert.equal(shows, 2, 'the field has the letters already');
  player.emit('keyboard', { open: true });
  other.focus();
  page.window.fire('focus');
  assert.equal(shows, 2, 'the keyboard is there: nothing to open');
  player.emit('keyboard', { open: false });
  page.window.fire('focus');
  assert.equal(shows, 2, 'somebody closed it: it stays closed');
  field.destroy();
});

test('3e. The browser gave the field its letters under a question of the app: the keyboard still comes afterwards', () => {
  const page = install({ couchPlayer: makeFakePlayer() });
  let shows = 0;
  let isInFront = false;
  document.hasFocus = () => isInFront;
  globalThis.CouchAndroid = { showKeyboard: () => { shows += 1; } };
  const field = createTvField();
  page.screen.append(field.box);
  field.open();
  assert.equal(document.activeElement, field.input, 'the browser says the field has the letters');
  isInFront = true;
  page.window.fire('focus');
  assert.equal(shows, 2, 'but nothing could open for a page that was not in front');
  page.window.fire('focus');
  assert.equal(shows, 2, 'once is enough');
  field.destroy();
});

test('3e2. Android takes the letters off the field just after its own question went: the field asks for the keyboard again', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const page = install({ couchPlayer: makeFakePlayer() });
  let isInFront = false;
  document.hasFocus = () => isInFront;
  let shown = 0;
  globalThis.CouchAndroid = { showKeyboard: () => { shown += 1; } };
  const field = createTvField();
  page.screen.append(field.box);
  const lose = () => { field.input.blur(); field.input.fire('blur'); };
  field.open();
  isInFront = true;
  page.window.fire('focus');
  assert.equal(document.activeElement, field.input);
  const before = shown;
  t.mock.timers.tick(12);
  lose();
  t.mock.timers.tick(79);
  assert.equal(shown, before);
  t.mock.timers.tick(1);
  assert.equal(document.activeElement, field.input, 'it has its letters back');
  assert.equal(shown, before + 1);
  assert.equal(field.isOpen, true);

  // Once more: still. But a field that lost them long after opening, or that somebody closed, is left alone.
  lose();
  t.mock.timers.tick(80);
  assert.equal(shown, before + 2);
  t.mock.timers.tick(2000);
  lose();
  t.mock.timers.tick(200);
  assert.equal(shown, before + 2);
  field.close();
  field.open();
  const again = shown;
  field.close();
  t.mock.timers.tick(200);
  assert.equal(shown, again);
  field.destroy();
  delete globalThis.CouchAndroid;
});

test('3e3. The keyboard comes, goes and comes again while the page gets its place back: the field stays open', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const player = makeFakePlayer();
  const page = install({ couchPlayer: player });
  document.hasFocus = () => true;
  let shown = 0;
  globalThis.CouchAndroid = { showKeyboard: () => { shown += 1; } };
  let closed = 0;
  const field = createTvField({ onClosed: () => { closed += 1; } });
  page.screen.append(field.box);
  const news = (open) => player.emit('keyboard', { open });
  const lose = () => { field.input.blur(); field.input.fire('blur'); t.mock.timers.tick(80); };

  // As heard on a real Android TV: there, gone, and there again a third of a second later.
  field.open(); lose();
  news(true); news(false);
  t.mock.timers.tick(320);
  news(true);
  t.mock.timers.tick(3000);
  assert.equal(field.isOpen, true);
  assert.equal(closed, 0);

  // It stays away after the letters were lost: the field asks for it once more, and gives up when it does not come.
  field.close(); field.open(); lose();
  const before = shown;
  news(true); news(false);
  t.mock.timers.tick(599);
  assert.equal(shown, before);
  t.mock.timers.tick(1);
  assert.equal(shown, before + 1);
  assert.equal(field.isOpen, true);
  t.mock.timers.tick(1500);
  assert.equal(field.isOpen, false);
  assert.equal(closed, 1);

  // Somebody closes a keyboard that has only just come: nothing was lost, so the field closes at once and stays closed.
  field.open();
  const quick = shown;
  news(true); news(false);
  assert.equal(field.isOpen, false);
  t.mock.timers.tick(3000);
  assert.equal(shown, quick);

  // Later on that also goes for a field that did lose its letters.
  field.open(); lose(); news(true);
  t.mock.timers.tick(1500);
  news(false);
  assert.equal(field.isOpen, false);
  field.destroy();
  delete globalThis.CouchAndroid;
});

test('3f. Closed and opened again at once: the keyboard that is still leaving does not take the new one with it', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1000000 });
  try {
    const player = makeFakePlayer();
    const page = install({ couchPlayer: player });
    let closed = 0;
    const field = createTvField({ onClosed: () => { closed += 1; } });
    page.screen.append(field.box);
    const again = () => {
      field.open();
      player.emit('keyboard', { open: true });
      t.mock.timers.tick(5000);
      field.input.fire('keydown', { keyCode: 65376 });
      t.mock.timers.tick(120);
      field.open();
    };
    // Android never took it away: no word comes, and the arrows of the keyboard still walk through the word.
    again();
    field.input.fire('keydown', { key: 'ArrowLeft' });
    assert.equal(field.isOpen, true);
    // Android tells of the old one going, a moment late, and then of the new one.
    field.close();
    player.emit('keyboard', { open: false });
    again();
    player.emit('keyboard', { open: false });
    assert.equal(field.isOpen, true, 'that was the old one');
    player.emit('keyboard', { open: true });
    t.mock.timers.tick(150);
    player.emit('keyboard', { open: false });
    assert.equal(field.isOpen, false, 'and this is the new one, however short it was there');
    assert.equal(closed, 1);
    field.destroy();
  } finally {
    t.mock.timers.reset();
  }
});

test('3g. A key the keyboard keeps for itself (229) neither ends the typing nor moves the remote', () => {
  const page = install({ couchPlayer: makeFakePlayer() });
  let done = 0;
  const field = createTvField({ onDone: () => { done += 1; } });
  page.screen.append(field.box);
  field.open();
  for (const key of ['Enter', 'ArrowDown', 'ArrowUp', 'Process', 'Unidentified']) {
    const event = { key, keyCode: 229, preventDefault() { this.stopped = true; }, stopPropagation() {} };
    assert.equal(field.handleKeyDown(event), true, key);
    assert.equal(event.stopped, undefined, `${key} goes to the keyboard`);
    assert.equal(field.isOpen, true, key);
  }
  field.handleKeyDown({ key: 'Enter', keyCode: 13, preventDefault() {}, stopPropagation() {} });
  assert.equal(done, 1, 'the search key of the keyboard is an ordinary Enter');
  field.destroy();
});

test('4. TV Search: Back closes only keyboard while open; arrows close and move; keys never prevented or typed twice; Done lands after poll', async (t) => {
  const player = makeFakePlayer();
  let showCalls = 0;
  const android = {
    abilities: () => JSON.stringify({ containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    showKeyboard: () => { showCalls += 1; },
  };
  let searchHits = 0;
  svc.state.searchBuilder = ({ q, buildTitlesMap, lang }) => {
    if (q === 'slow') {
      searchHits += 1;
      if (searchHits === 1) {
        return { is_complete: false, words: [], rows: [], genres: [], titles: {} };
      }
      return {
        is_complete: true,
        words: [],
        rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2001'] }],
        genres: [],
        titles: buildTitlesMap(['movie-2001'], lang, false),
      };
    }
    return null;
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/home', {
    storedEntries: deviceEntries('maple'),
    couchPlayer: player,
    android,
  });
  await waitUntil(() => page.screen.querySelector('.rail'));

  // Open Search via rail (no voice -> keyboard opens immediately!)
  page.press('ArrowLeft', 'ArrowDown', 'Enter');
  await waitUntil(() => page.screen.querySelector('.search-menu'));
  const box = page.screen.querySelector('.tv-field');
  const input = page.screen.querySelector('.tv-field-input');
  assert.equal(focused(page), box);
  assert.equal(box.classList.contains('is-open'), true);
  assert.equal(document.activeElement, input);
  assert.equal(showCalls, 1);

  // Letters, digits, space and Backspace while input focused: NEVER prevented and NEVER double-typed!
  for (const key of ['a', '5', ' ', 'Backspace']) {
    let prevented = 0;
    page.window.fire('keydown', { key, target: input, timeStamp: 10000, preventDefault: () => { prevented += 1; } });
    assert.equal(prevented, 0, `${key} is not prevented while typing in TV field`);
    assert.equal(input.value, '', `${key} is not double-typed by main.js`);
  }

  // Samsung Return (10009) while field is open -> closes ONLY keyboard, stays in Search!
  page.down('Unidentified', { keyCode: 10009 });
  assert.equal(box.classList.contains('is-open'), false, '10009 closes keyboard');
  assert.equal(document.activeElement, box);
  assert.ok(page.screen.querySelector('.search-menu'), '10009 did NOT leave Search');

  // Re-open with OK, then shell keyboard {open: false} closes it!
  page.press('Enter');
  assert.equal(box.classList.contains('is-open'), true);
  assert.equal(showCalls, 2);
  player.emit('keyboard', { open: true });
  player.emit('keyboard', { open: false });
  assert.equal(box.classList.contains('is-open'), false);
  assert.equal(document.activeElement, box);

  // Re-open with OK, then shell Back closes ONLY keyboard; next shell Back leaves Search!
  page.press('Enter');
  assert.equal(box.classList.contains('is-open'), true);
  player.emit('key', { action: 'back' });
  assert.equal(box.classList.contains('is-open'), false);
  assert.ok(page.screen.querySelector('.search-menu'), 'shell Back while open only closes keyboard');

  // Re-open, type 'slow' (turn 0 empty & is_complete:false -> poll 1 brings movie-2001), press Done immediately!
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1700000000000 });
  try {
    page.press('Enter');
    input.value = 'slow';
    input.fire('input');
    for (let i = 0; i < 60 && !page.screen.querySelector('.search-window').textContent.includes('slow'); i++) await waitMs(10);
    // Press Samsung Done (65376) before poll 1 returns results
    page.down('Unidentified', { keyCode: 65376 });
    assert.equal(box.classList.contains('is-open'), false);
    assert.equal(focused(page), box, 'stays on field while waiting for results');
    // Poll 1 at 400ms brings movie-2001 -> remote lands on first result as soon as there is one!
    t.mock.timers.tick(400);
    for (let i = 0; i < 60 && !focused(page)?.classList.contains('card'); i++) await waitMs(10);
    assert.equal(focused(page).dataset.id, 'movie-2001', 'Done lands on first result when poll arrives');
  } finally {
    t.mock.timers.reset();
  }

  // Up from first word goes to field even when mic button is present!
  const voiceAndroid = {
    ...android,
    canListen: () => true,
    listen: () => {},
    stopListening: () => {},
  };
  const vPage = await openApp('/?view=tv&profile=maple-nora#/search', {
    storedEntries: deviceEntries('maple'),
    couchPlayer: makeFakePlayer(),
    android: voiceAndroid,
  });
  await waitUntil(() => vPage.screen.querySelectorAll('.search-word').length === 4);
  const vBox = vPage.screen.querySelector('.tv-field');
  const vMic = vPage.screen.querySelector('.voice-btn');
  assert.equal(focused(vPage), vBox);
  vPage.press('ArrowLeft');
  assert.equal(focused(vPage), vMic);
  vPage.press('ArrowDown');
  assert.ok(focused(vPage).classList.contains('search-word'));
  vPage.press('ArrowUp');
  assert.equal(focused(vPage), vBox, 'Up from first word lands on field, not mic');

  // Done with nothing found while mic IS present stays on FIELD (not mic!)
  vPage.press('Enter'); // opens field
  const vInput = vPage.screen.querySelector('.tv-field-input');
  vInput.value = 'zzzznone';
  vInput.fire('input');
  await waitUntil(() => vPage.screen.querySelector('.search-window').textContent.includes('Nothing found'));
  vPage.press('Enter');
  assert.equal(focused(vPage), vBox, 'Done with nothing found stays on field, not mic');
});

test('5. TV Connect: auto-open, filtering, wrong keeps keyboard open, right closes it, Back closes only keyboard, trouble button reachable', async () => {
  const player = makeFakePlayer();
  let showCalls = 0;
  const android = { showKeyboard: () => { showCalls += 1; } };

  // Start offline to also test trouble button placement and navigation!
  svc.state.away = true;
  const page = await openApp('/?view=tv', { couchPlayer: player, android });
  await waitUntil(() => page.screen.querySelector('.connect-boxes'));

  const box = page.screen.querySelector('.connect-boxes');
  const input = box.querySelector('.tv-field-input');
  assert.equal(page.screen.querySelector('.connect-pad'), null);
  assert.equal(page.screen.querySelectorAll('.connect-box').length, 8);
  assert.equal(focused(page), box);
  assert.equal(box.classList.contains('is-open'), true, 'keyboard opens by itself');
  assert.equal(document.activeElement, input);
  assert.equal(showCalls, 1);

  // Back while keyboard open -> closes ONLY keyboard (does NOT exit or erase!)
  input.value = 'ab';
  input.fire('input');
  assert.equal(page.screen.querySelectorAll('.connect-box').map((b) => b.textContent).join(''), 'AB');
  page.down('Unidentified', { keyCode: 10009 });
  assert.equal(box.classList.contains('is-open'), false);
  assert.equal(document.activeElement, box);
  assert.equal(page.screen.querySelectorAll('.connect-box').map((b) => b.textContent).join(''), 'AB', 'Back closed keyboard without erasing');

  // OK on white box opens keyboard again
  page.press('Enter');
  assert.equal(box.classList.contains('is-open'), true);
  assert.equal(showCalls, 2);

  // Submitting while offline -> empties boxes, keeps sentence & keyboard open, adds trouble button below
  input.value = FAMILY_CODE;
  input.fire('input');
  await waitUntil(() => page.screen.querySelector('.btn-trouble'));
  assert.equal(page.screen.querySelectorAll('.connect-box').map((b) => b.textContent).join(''), '', 'boxes emptied');
  assert.equal(box.classList.contains('is-open'), true, 'keyboard stays open after failed submit');
  assert.equal(document.activeElement, input);

  // ArrowDown closes keyboard AND moves remote onto trouble button!
  page.press('ArrowDown');
  assert.equal(box.classList.contains('is-open'), false, 'ArrowDown closed keyboard');
  assert.equal(focused(page), page.screen.querySelector('.btn-trouble'), 'ArrowDown reached trouble button');

  // ArrowUp returns to boxes (white next box, keyboard closed); OK opens keyboard!
  page.press('ArrowUp');
  assert.equal(focused(page), box);
  assert.equal(box.classList.contains('is-open'), false);
  page.press('Enter');
  assert.equal(box.classList.contains('is-open'), true);

  // Now go online -> right code (with lowercase, spaces, dashes, invalid chars) connects and closes keyboard!
  svc.state.away = false;
  input.value = `0o1i-l ${FAMILY_CODE.slice(0, 4).toLowerCase()} ${FAMILY_CODE.slice(4)}`;
  input.fire('input');
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  assert.equal(box.classList.contains('is-open'), false, 'keyboard closed on right code');
  assert.notEqual(document.activeElement, input);
});

test('5b. TV Connect: the text under the boxes is left alone while the keyboard is in the middle of a word', async (t) => {
  const player = makeFakePlayer();
  const page = await openApp('/?view=tv', { couchPlayer: player, android: { showKeyboard() {} } });
  await waitUntil(() => page.screen.querySelector('.connect-boxes'));
  const box = page.screen.querySelector('.connect-boxes');
  const input = box.querySelector('.tv-field-input');
  const code = () => page.screen.querySelectorAll('.connect-box').map((b) => b.textContent).join('');

  input.fire('compositionstart');
  input.value = 'k7r-';
  input.fire('input');
  assert.equal(code(), 'K7R', 'the boxes already show the code');
  assert.equal(input.value, 'k7r-', 'the word of the keyboard is still its own');
  input.fire('compositionend');
  assert.equal(input.value, 'K7R', 'tidied once the word is finished');
  input.value = 'K7Rm';
  input.fire('input');
  assert.equal(input.value, 'K7RM', 'letters that come one by one are tidied at once');

  // A wrong code after it was opened with half a code in it: the empty field counts as untouched.
  page.down('Unidentified', { keyCode: 10009 });
  page.press('Enter');
  assert.equal(box.classList.contains('is-open'), true);
  svc.state.away = true;
  input.value = FAMILY_CODE;
  input.fire('input');
  await waitUntil(() => code() === '');
  svc.state.away = false;
  const now = Date.now();
  t.mock.timers.enable({ apis: ['Date'], now: now + 5000 });
  try {
    input.fire('keydown', { key: 'Enter' });
    assert.equal(box.classList.contains('is-open'), true, 'one OK brings the keyboard back');
  } finally {
    t.mock.timers.reset();
  }
});

test('5c. Nothing in the page calls a function that a browser from 2017 lacks and the old-browser page does not bring', () => {
  const folder = new URL('../site/js/', import.meta.url);
  const tooNew = /\.(finally|matchAll|replaceAll|trimStart|trimEnd|toggleAttribute|findLast|findLastIndex|toSorted|toReversed|getAnimations)\(|Promise\.(allSettled|any)\(|Object\.(hasOwn|groupBy)\(|\b(structuredClone|queueMicrotask)\(/;
  for (const name of readdirSync(folder).filter((f) => f.endsWith('.js'))) {
    readFileSync(new URL(name, folder), 'utf8').split('\n').forEach((line, i) => {
      const code = line.replace(/\/\/ .*$/, '');
      assert.ok(!tooNew.test(code), `${name}:${i + 1} ${code.trim().slice(0, 90)}`);
    });
  }
});

test('6. Unused removals & Chromium 56 CSS compliance for TV connect and TV search', () => {
  // PAD and KNOWN gone from connect.js
  assert.equal('PAD' in connectMod, false, 'PAD removed from connect.js');
  const connectSrc = readFileSync(new URL('../site/js/connect.js', import.meta.url), 'utf8');
  assert.doesNotMatch(connectSrc, /\b(PAD|KNOWN)\b/, 'PAD and KNOWN removed from connect.js');

  // key.space, key.delete, key.clear gone from all 20 language JSONs and index.js
  const langDir = new URL('../site/lang/', import.meta.url);
  for (const file of readdirSync(langDir).filter((f) => f.endsWith('.json') || f === 'index.js')) {
    const raw = readFileSync(new URL(file, langDir), 'utf8');
    assert.doesNotMatch(raw, /"key\.(space|delete|clear)"/, `${file} has no removed key.* entries`);
  }

  // TV CSS compliance (connect + search): no Chromium 56 unsafe features, no borders/shadows, no leftover .key/.connect-line
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  assert.doesNotMatch(tvCss, /\.keys-line|\.key-space|\.key-delete|\.key-clear|\.connect-line|\.tv \.key\b/, 'no dead keyboard CSS in tv.css');
  assert.doesNotMatch(baseCss, /\.connect-line|\.\bkey\b/, 'no dead keyboard CSS in base.css');

  const connectBlock = tvCss.slice(tvCss.indexOf('/* A device that is not connected yet.'), tvCss.indexOf('/* The next episode.'));
  assert.ok(connectBlock.length > 100);
  assert.doesNotMatch(connectBlock, /\b(display:\s*grid|gap:|inset:|aspect-ratio|clamp\(|min\(|visualViewport)\b|:is\(|:focus-visible|:focus-within|border(?:-bottom)?\s*:|box-shadow/, 'TV connect CSS is Chromium 56 safe');
  assert.match(connectBlock, /\.tv \.connect-boxes \.tv-field-input \{[^}]*width: 100%; height: 100%; opacity: 0;/, 'connect input has real size and is invisible');
  assert.match(connectBlock, /\.tv \.connect-boxes\.is-focus \.connect-box\.is-next \{ background: #fff;/, 'next empty connect box is white when focused');

  const searchBlock = tvCss.slice(tvCss.indexOf('/* Search:'), tvCss.indexOf('.tv .player'));
  assert.match(searchBlock, /\.tv \.search-menu \.tv-field\.is-open \{ background: #1c1c1c; color: #fff !important; \}/, 'open TV field is #1c1c1c with white text');

  // Verify upper-half layout math (all above 540px on 1920x1080):
  const connectTop = Number(connectBlock.match(/\.tv \.connect \{[^}]*top: (\d+)px/)?.[1]);
  assert.ok(connectTop > 0 && connectTop + 70 + 48 + 128 + 28 + 44 < 540, `TV connect fits in upper half (top=${connectTop})`);
  const searchTop = Number(searchBlock.match(/\.tv \.search-menu \{[^}]*top: (\d+)px/)?.[1]);
  assert.ok(searchTop + 60 + 20 + 6 * 60 < 540, `TV search field + 6 words fit in upper half (top=${searchTop})`);
});
