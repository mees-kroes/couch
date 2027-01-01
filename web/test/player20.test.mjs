// Reworked player screen: icon-only openers, skip indicator & phone taps, minimal menus, screen turning, and single-owner animations.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { resetBridge, turnScreen } from '../site/js/bridge.js';
import { enableDemo } from '../site/js/demo.js';
import { registerLanguage } from '../site/js/language.js';
import { setLevel } from '../site/js/motion.js';
import { store } from '../site/js/store.js';

enableDemo();
registerLanguage('nl', JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8')));

let run = 0;
const people = ['alex', 'sam', 'robin'];
const kept = new Map(people.map((id) => [id, { progress: [...store.person(id).progress], watched: [...store.person(id).watched].map(([k, v]) => [k, [...v]]) }]));
function fresh() {
  for (const id of people) {
    store.person(id).progress = new Map(kept.get(id).progress);
    store.person(id).watched = new Map(kept.get(id).watched.map(([k, v]) => [k, new Set(v)]));
  }
  for (const list of ['playing', 'refused', 'broken']) store[list].clear();
  Object.assign(store, { quality: null, settings: null, unattended: 0, wishes: 0, player: { volume: 1, muted: false } });
  setLevel(null);
  resetBridge();
  delete globalThis.CouchAndroid;
  delete globalThis.screen;
}
afterEach(fresh);

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const BASE = 'http://127.0.0.1/?demo=1&chrome=0';
async function start(rest, { settings } = {}) {
  const page = install({ url: `${BASE}${/find=/.test(rest) ? '' : '&find=0'}&${rest}` });
  if (settings) page.stored.set('couch-preview-settings', typeof settings === 'string' ? settings : JSON.stringify({ alex: settings }));
  await import(`../site/js/main.js?p20=${run++}`);
  return page;
}
const timed = (rest, body, options) => async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  await body(await start(rest, options), (ms) => t.mock.timers.tick(ms));
};
const one = (page, sel) => page.screen.querySelector(sel);
const all = (page, sel) => page.screen.querySelectorAll(sel);
const focused = (page) => one(page, '.is-focus');

// 1. Two buttons without words -----------------------------------------------

test('audio/subtitles and quality buttons have aria-labels, no titles, and phone shows only the icon', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start(`view=${view}&profile=alex#/play/sintel`);
    const lang = one(page, '.player-languages');
    const qual = one(page, '.player-quality');
    assert.equal(lang.getAttribute('aria-label'), 'Audio and subtitles', view);
    assert.equal(qual.getAttribute('aria-label'), 'Quality', view);
    assert.equal(lang.getAttribute('title'), null, `${view} languages has no title tooltip`);
    assert.equal(qual.getAttribute('title'), null, `${view} quality has no title tooltip`);
    assert.ok(lang.querySelector('svg.icon'), `${view} languages has icon`);
    assert.ok(qual.querySelector('svg.icon'), `${view} quality has icon`);
    if (view === 'phone') {
      assert.equal(lang.textContent, '', 'phone languages button has no word');
      assert.equal(qual.textContent, '', 'phone quality button has no word');
    } else if (view === 'desktop') {
      const word = qual.querySelector('.player-opener-word');
      assert.ok(word, 'desktop has unfolding word wrapper');
      assert.equal(word.getAttribute('aria-hidden'), 'true');
      assert.equal(qual.children[0], word, 'word unfolds to the left of the icon');
      assert.equal(qual.children[1].tagName, 'SVG');
    }
  }
});

// 2. Skipping indicator (.player-jump) & phone taps --------------------------

test('skipping adds up within 900 ms, resets on other direction, clamps to end of film, and respects motion levels', timed('view=desktop&profile=robin#/play/sintel', async (page, wait) => {
  document.activeElement = document.body;
  setLevel('full');
  const jump = () => one(page, '.player-jump');
  const jumpText = () => one(page, '.player-jump-text')?.textContent;
  const said = () => one(page, '.for-ears').textContent;

  assert.equal(jump().getAttribute('aria-hidden'), 'true');
  assert.equal(jump().hidden, true);

  // Three presses right within 900 ms -> "30 s"
  page.press('ArrowRight');
  assert.equal(jump().hidden, false);
  assert.ok(jump().classList.contains('is-forward'));
  assert.equal(jump().querySelector('svg').querySelectorAll('path').length, 3, 'three chevrons in one SVG');
  assert.equal(jumpText(), '10 s');
  assert.equal(said(), 'Forward 10 s');
  const enterAnim = document.animations.at(-1);
  assert.equal(enterAnim.target, jump());
  assert.equal(enterAnim.options.duration, 120);
  assert.match(enterAnim.frames[0].transform, /-12px/, 'moves 12px in forward direction');

  wait(300);
  page.press('ArrowRight');
  assert.equal(jumpText(), '20 s');
  wait(300);
  page.press('ArrowRight');
  assert.equal(jumpText(), '30 s');
  assert.equal(said(), 'Forward 30 s');

  // Five more presses within 900 ms -> 80 s -> "1:20"
  for (let i = 0; i < 5; i++) { wait(100); page.press('ArrowRight'); }
  assert.equal(jumpText(), '1:20');
  assert.equal(said(), 'Forward 1:20');

  // Press in the other direction starts again on the back side.
  wait(200);
  page.press('ArrowLeft');
  assert.ok(jump().classList.contains('is-back') && !jump().classList.contains('is-forward'));
  assert.equal(jumpText(), '10 s');
  assert.equal(said(), 'Back 10 s');
  assert.match(document.animations.at(-1).frames[0].transform, /12px/, 'moves 12px in back direction');

  // Stays 700 ms after last press, fades in 160 ms.
  wait(699);
  assert.equal(jump().hidden, false);
  wait(1);
  const outAnim = document.animations.at(-1);
  assert.equal(outAnim.target, jump());
  assert.equal(outAnim.options.duration, 160);
  wait(160);
  assert.equal(jump().hidden, true);

  // Dragging the bar (range input) does NOT show .player-jump.
  const range = one(page, '.player-range');
  const total = Number(range.getAttribute('max'));
  range.value = String(total - 4);
  range.fire('input');
  range.fire('change');
  assert.equal(jump().hidden, true, 'dragging the bar never shows .player-jump');

  // At 4 seconds before the end, pressing right says "4 s", not "10 s".
  page.press('ArrowRight');
  assert.equal(jump().hidden, false);
  assert.equal(jumpText(), '4 s');
  assert.equal(said(), 'Forward 4 s');

  // Light mode: opacity only (no transform).
  wait(1000);
  setLevel('light');
  document.animations = [];
  page.press('ArrowLeft');
  assert.equal(document.animations[0].frames[0].transform, undefined, 'light mode uses opacity only');

  // Reduced motion / none: nothing animates.
  wait(1000);
  setLevel('none');
  document.animations = [];
  page.press('ArrowLeft');
  assert.equal(document.animations.length, 0, 'none mode does not animate');
  wait(700);
  assert.equal(jump().hidden, true);
}));

test('phone: single tap toggles controls without pausing, double tap on outer third skips, further taps within 900 ms add up', timed('view=phone&profile=robin#/play/sintel', async (page, wait) => {
  const player = one(page, '.player');
  const picture = one(page, '.player-picture');
  const toggle = () => one(page, '.player-toggle').getAttribute('aria-label');
  const time = () => one(page, '.player-time').textContent;
  const jumpText = () => one(page, '.player-jump-text')?.textContent;
  picture.getBoundingClientRect = () => ({ left: 0, top: 0, width: 360, height: 640 });

  // Middle third tap acts at once: hides controls, does NOT pause.
  assert.equal(player.classList.contains('is-quiet'), false);
  picture.fire('click', { clientX: 180 });
  assert.equal(player.classList.contains('is-quiet'), true, 'middle third hides controls immediately');
  assert.equal(toggle(), 'Pause', 'tapping picture on phone no longer pauses');
  picture.fire('click', { clientX: 180 });
  assert.equal(player.classList.contains('is-quiet'), false, 'middle third shows controls immediately');

  // Pause button still pauses.
  one(page, '.player-toggle').click();
  assert.equal(toggle(), 'Play');
  one(page, '.player-toggle').click();
  assert.equal(toggle(), 'Pause');

  // Single tap on outer third waits 280 ms before toggling controls.
  picture.fire('click', { clientX: 300 });
  assert.equal(player.classList.contains('is-quiet'), false, 'outer third waits for possible second tap');
  wait(279);
  assert.equal(player.classList.contains('is-quiet'), false);
  wait(1);
  assert.equal(player.classList.contains('is-quiet'), true, 'single outer tap toggles controls after 280 ms');

  // Double tap on right third within 280 ms skips 10 s without toggling controls!
  picture.fire('click', { clientX: 300 });
  wait(150);
  picture.fire('click', { clientX: 310 });
  assert.equal(player.classList.contains('is-quiet'), true, 'double tap did not toggle controls');
  assert.equal(time(), '0:10');
  assert.equal(jumpText(), '10 s');

  // Further taps on same outer third within 900 ms (even > 280 ms) each skip 10 more!
  wait(450);
  picture.fire('click', { clientX: 320 });
  assert.equal(time(), '0:20');
  assert.equal(jumpText(), '20 s');

  // Double tap on left third skips back 10 s (1 s of playback also ticked past 1000 ms).
  wait(200);
  picture.fire('click', { clientX: 40 });
  wait(120);
  picture.fire('click', { clientX: 50 });
  assert.equal(time(), '0:11');
  assert.ok(one(page, '.player-jump').classList.contains('is-back'));
  assert.equal(jumpText(), '10 s');
}));

test('desktop: clicking the picture still pauses', async () => {
  const page = await start('view=desktop&profile=robin#/play/sintel');
  one(page, '.player-picture').click();
  assert.equal(one(page, '.player-toggle').getAttribute('aria-label'), 'Play');
});

// 3. Minimal menus -----------------------------------------------------------

test('quality menu: no header/back on first page, rows say only their name, Takes a moment / Changing / Doesn’t work', timed('view=tv&profile=alex&menu=quality#/play/charge', async (page, wait) => {
  const panel = one(page, '.panel');
  assert.equal(panel.getAttribute('aria-label'), 'Quality');
  assert.equal(panel.querySelector('.panel-top'), null, 'no title bar or back arrow on first page');
  assert.equal(panel.querySelector('h2'), null);
  assert.equal(panel.querySelector('h3').textContent, 'Quality');

  const rows = all(page, '.quality');
  assert.deepEqual(rows.map((r) => r.querySelector('.choice-name').textContent), ['4K', 'Full HD', 'HD', 'SD']);
  assert.equal(rows[0].querySelector('.choice-note'), null, 'instant row has no note');
  assert.equal(rows[3].querySelector('.choice-note').textContent, 'Takes a moment', 'non-instant row says Takes a moment');
  assert.doesNotMatch(panel.textContent, /HDR|Instant|Direct|Lantern|Meadow|Harbour|Quarry|English|Dutch|p2p|HEVC|1080p|2160p/i);
  assert.equal(focused(page).querySelector('.choice-name').textContent, '4K', 'remote opens on current choice');

  // Switch to Full HD: shows "Changing" on Full HD row while switching.
  page.press('ArrowDown', 'Enter');
  assert.equal(all(page, '.quality')[1].querySelector('.choice-note').textContent, 'Changing');
  wait(1500);
  assert.equal(all(page, '.quality')[1].getAttribute('aria-pressed'), 'true');
  assert.equal(all(page, '.quality')[1].querySelector('.choice-note'), null);
}));

test('quality menu: failed row stays in place and shows Doesn’t work; Dutch words match', timed('view=phone&profile=alex&menu=quality#/play/orbital-horizon/2/3', async (page, wait) => {
  const hdRow = () => all(page, '.quality').find((r) => r.querySelector('.choice-name').textContent === 'HD');
  hdRow().click();
  assert.equal(hdRow().querySelector('.choice-note').textContent, 'Changing');
  wait(1500);
  assert.ok(hdRow(), 'failed row stays where it is');
  assert.equal(hdRow().querySelector('.choice-note').textContent, 'Doesn’t work');

  // Dutch check for all requested words.
  store.broken.clear();
  const nl = await start('view=tv&profile=alex&lang=nl&menu=quality#/play/orbital-horizon/2/3');
  const nlRows = () => all(nl, '.quality');
  assert.equal(nlRows().find((r) => r.querySelector('.choice-name').textContent === 'SD').querySelector('.choice-note').textContent, 'Even wachten');
  assert.equal(one(nl, '.panel-fix-ask').textContent, 'Klopt het niet?');
  assert.equal(one(nl, '.panel-try').textContent, 'Probeer een andere');
  nlRows().find((r) => r.querySelector('.choice-name').textContent === 'HD').click();
  assert.equal(nlRows().find((r) => r.querySelector('.choice-name').textContent === 'HD').querySelector('.choice-note').textContent, 'Even wisselen');
  wait(1500);
  assert.equal(nlRows().find((r) => r.querySelector('.choice-name').textContent === 'HD').querySelector('.choice-note').textContent, 'Werkt niet');
}));

test('quality menu: Try another one acts at once from first page, Previous appears only after, No other one is disabled', timed('view=tv&profile=robin&menu=quality#/play/sintel', async (page, wait) => {
  assert.equal(one(page, '.panel-fix-ask').textContent, 'Not right?');
  assert.equal(one(page, '.panel-try').textContent, 'Try another one');
  assert.ok(!one(page, '.panel-before'), 'hidden before anyone used Try another one');

  // Acts at once on the first page (no second page!), menu stays open, current quality row shows Changing.
  one(page, '.panel-try').click();
  assert.equal(one(page, '.panel-top'), null, 'still on the first page');
  const currentRow = () => all(page, '.quality').find((r) => r.getAttribute('aria-pressed') === 'true');
  assert.equal(currentRow().querySelector('.choice-note').textContent, 'Changing');
  wait(1500);
  assert.equal(currentRow().querySelector('.choice-note'), null);
  assert.equal(one(page, '.panel-fix').textContent, 'PreviousTry another one', 'it takes the place of the question, so nothing moves');

  // Everything there is, one after the other.
  for (let i = 0; i < 80 && !one(page, '.panel-try').hasAttribute('disabled'); i++) {
    one(page, '.panel-try').click();
    wait(1500);
  }
  assert.equal(one(page, '.panel-try').textContent, 'No other one');
  assert.equal(one(page, '.panel-try').hasAttribute('disabled'), true, 'No other one is not pressable');

  // Going back restores previous version and re-enables Try another one.
  one(page, '.panel-before').click();
  wait(1500);
  assert.equal(one(page, '.panel-try').textContent, 'Try another one');
  assert.equal(one(page, '.panel-try').hasAttribute('disabled'), false);
}));

test('languages menu: audio column gone with one language, present with two+, deeper pages have back arrow and title', async () => {
  // Sintel has only 1 audio language (en) -> only Subtitles column, no Audio column!
  const oneLang = await start('view=tv&profile=alex&menu=languages#/play/sintel');
  const panel1 = one(oneLang, '.panel');
  assert.equal(panel1.querySelector('.panel-top'), null, 'no title line on first page');
  assert.equal(panel1.getAttribute('aria-label'), 'Audio and subtitles');
  assert.deepEqual(all(oneLang, '.panel-column').map((c) => c.querySelector('h3').textContent), ['Subtitles']);
  assert.equal(panel1.classList.contains('is-wide'), false);

  // "Not right?" works on this very page. "More languages" has a right chevron and opens page 2 with back arrow + title.
  assert.equal(one(oneLang, '.panel-fix-ask').textContent, 'Not right?');
  one(oneLang, '.panel-try').click();
  assert.ok(!one(oneLang, '.panel-top'), 'another one is tried without a deeper page');
  const moreBtn = one(oneLang, '.choice-others');
  assert.ok(moreBtn.querySelector('svg.icon'), 'More languages has chevron');
  moreBtn.click();
  assert.ok(one(oneLang, '.panel-top'), 'deeper page has header');
  assert.ok(one(oneLang, '.panel-back'), 'deeper page has back arrow');
  assert.equal(one(oneLang, '.panel').querySelector('h2').textContent, 'More languages');

  // Coffee Run has 2 audio languages (ko + en) -> both Audio and Subtitles columns!
  const twoLang = await start('view=tv&profile=alex&menu=languages#/play/coffee-run');
  assert.deepEqual(all(twoLang, '.panel-column').map((c) => c.querySelector('h3').textContent), ['Audio', 'Subtitles']);
  assert.equal(one(twoLang, '.panel').classList.contains('is-wide'), true);
});

// 4. Phone turns (turnScreen) ------------------------------------------------

test('turnScreen: in Android app with and without turn(), in browser that refuses, and between two episodes', async () => {
  // Android app with CouchAndroid.turn
  const calls = [];
  globalThis.CouchAndroid = { turn: (on) => calls.push(on) };
  const page = await start('view=phone&profile=alex#/title/orbital-horizon');
  assert.deepEqual(calls, [], 'non-play route does not turn');
  one(page, '.btn-main').click();
  assert.deepEqual(calls, [true], 'entering play turns screen on in same turn');
  // Next episode: does NOT turn back in between!
  one(page, '.player-following').click();
  assert.deepEqual(calls, [true], 'going from one episode to the next does not turn back in between');
  // Back to title page: turns off.
  one(page, '.player-back').click();
  assert.deepEqual(calls, [true, false], 'leaving play turns screen off');

  // Live channel play route also turns screen on.
  await start('view=phone&profile=alex#/channel/matinee');
  assert.deepEqual(calls, [true, false, true], 'live channel turns screen on');

  // Older Android app without CouchAndroid.turn: does nothing, never calls fullscreen.
  resetBridge();
  let fsCalled = 0;
  document.documentElement.requestFullscreen = () => { fsCalled += 1; return Promise.resolve(); };
  globalThis.CouchAndroid = {};
  turnScreen(true);
  turnScreen(false);
  assert.equal(fsCalled, 0, 'older Android app does nothing');

  // Phone browser: requests fullscreen on root element then locks landscape; unlocks & exits on leave.
  resetBridge();
  delete globalThis.CouchAndroid;
  const events = [];
  document.documentElement.requestFullscreen = () => { events.push('fs-in'); return Promise.resolve(); };
  document.exitFullscreen = () => { events.push('fs-out'); return Promise.resolve(); };
  globalThis.screen = {
    orientation: {
      lock: (o) => { events.push(`lock:${o}`); return Promise.resolve(); },
      unlock: () => { events.push('unlock'); },
    },
  };
  turnScreen(true);
  assert.deepEqual(events, ['fs-in'], 'requestFullscreen called synchronously');
  await Promise.resolve();
  assert.deepEqual(events, ['fs-in', 'lock:landscape']);
  turnScreen(true);
  await Promise.resolve();
  assert.deepEqual(events, ['fs-in', 'lock:landscape'], 'repeated true does not re-lock');
  turnScreen(false);
  assert.deepEqual(events, ['fs-in', 'lock:landscape', 'unlock', 'fs-out']);

  // Browser that refuses fullscreen (or missing APIs like iPhone): no error, no unhandled rejection, does not exit/unlock.
  resetBridge();
  const refused = [];
  document.documentElement.requestFullscreen = () => Promise.reject(new Error('NotAllowedError'));
  document.exitFullscreen = () => { refused.push('exit'); return Promise.resolve(); };
  globalThis.screen = {
    orientation: {
      lock: () => Promise.reject(new Error('NotSupportedError')),
      unlock: () => { refused.push('unlock'); },
    },
  };
  turnScreen(true);
  await Promise.resolve();
  await Promise.resolve();
  turnScreen(false);
  assert.deepEqual(refused, [], 'did not unlock or exit when request was refused');

  // Desktop and TV never turn the screen.
  resetBridge();
  const deskCalls = [];
  globalThis.CouchAndroid = { turn: (on) => deskCalls.push(on) };
  await start('view=desktop&profile=alex#/play/sintel');
  await start('view=tv&profile=alex#/play/sintel');
  assert.deepEqual(deskCalls, [], 'laptop and TV are never turned');
});

test('media keys rewind and fastForward show .player-jump, and menus open above their own button on desktop/TV', async () => {
  const keyHandlers = [];
  const fakePlayer = {
    platform: 'tizen',
    on(event, fn) { if (event === 'key') keyHandlers.push(fn); return () => {}; },
    load() {},
    stop() {},
    seek() {},
    play() {},
    pause() {},
    setAudioTrack() {},
    setSubtitleTrack() {},
  };
  const page = install({ url: `${BASE}&find=0&view=desktop&profile=robin#/play/sintel`, couchPlayer: fakePlayer });
  await import(`../site/js/main.js?p20=${run++}`);
  for (const fn of keyHandlers) fn({ action: 'fastForward' });
  assert.equal(one(page, '.player-jump').hidden, false);
  assert.ok(one(page, '.player-jump').classList.contains('is-forward'));
  assert.equal(one(page, '.player-jump-text').textContent, '10 s');
  for (const fn of keyHandlers) fn({ action: 'rewind' });
  assert.ok(one(page, '.player-jump').classList.contains('is-back'));
  assert.equal(one(page, '.player-jump-text').textContent, '10 s');

  // Menu opens above its own button on desktop.
  const playerEl = one(page, '.player');
  playerEl.offsetWidth = 1280;
  playerEl.getBoundingClientRect = () => ({ left: 0, right: 1280, top: 0, bottom: 720, width: 1280, height: 720 });
  const qualBtn = one(page, '.player-quality');
  qualBtn.getBoundingClientRect = () => ({ left: 990, right: 1034, top: 650, bottom: 694, width: 44, height: 44 });
  qualBtn.click();
  assert.equal(one(page, '.panel').style.right, '246px', 'Quality panel aligns over Quality button');
});

// 5. CSS rules: no second movement on one property & Chromium 56 TV safety ---

test('no element mixes script animation and CSS transition on the same property, and TV player CSS is Chromium 56 safe', () => {
  const cssDir = new URL('../site/css/', import.meta.url).pathname;
  const allCss = readdirSync(cssDir).filter((f) => f.endsWith('.css')).map((f) => [f, readFileSync(join(cssDir, f), 'utf8')]);
  const playerCss = readFileSync(join(cssDir, 'player.css'), 'utf8');

  // JS-animated player elements must have NO CSS transition or animation on opacity/transform.
  for (const [name, src] of allCss) {
    for (const [rule] of src.matchAll(/^([^{}\n]*(?:\.player-jump|\.panel(?:\s|\.|,|$)|\.panel-line)[^{}\n]*)\{([^}]*)\}/gm)) {
      assert.doesNotMatch(rule, /\b(transition|animation)\s*:/, `${name}: ${rule}`);
    }
  }

  // Only .desk .player-opener-word animates grid-template-columns; TV has no CSS grid or forbidden Chromium 56 features.
  for (const [line] of playerCss.matchAll(/^\.tv[^\n]*$/gm)) {
    assert.doesNotMatch(line, /\b(?:inset|gap|aspect-ratio)\s*:|\b(?:clamp|min)\(|:is\(|:where\(|display:\s*grid|grid-template-columns/, `TV rule not Chromium 56 safe: ${line}`);
  }
});
