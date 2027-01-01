// Calm motion: one curve, one table of times, full/light/none levels, gliding fill, unrolling menus, rise/leave, press sink, and CSS audit.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { CURVE, Glider, LEVELS, TIME, applyMotion, bindPress, isTizen4, leave, level, ms, riseIn, setLevel, swapPage, tap, unroll } from '../site/js/motion.js';

let run = 0;
const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

afterEach(() => {
  setLevel(null);
});

const boxAt = (left, top, width, height) => ({ left, top, width, height, right: left + width, bottom: top + height });

test('one easing curve and calm times: brief presses and leaves, unhurried arrivals, dialogs and glides', () => {
  assert.equal(CURVE, 'cubic-bezier(0.2, 0, 0, 1)');
  assert.deepEqual(LEVELS, ['full', 'light', 'none']);
  assert.ok(TIME.press >= 120, 'press >= 120 ms');
  assert.ok(TIME.leave >= 90 && TIME.leave <= 220, 'leave 90 to 220 ms');
  assert.ok(TIME.arrive >= 240 && TIME.arrive <= 320, 'arrive 240 to 320 ms');
  assert.ok(TIME.dialog >= 240 && TIME.dialog <= 320, 'dialog 240 to 320 ms');
  assert.ok(TIME.stagger >= 12 && TIME.stagger <= 28, 'stagger 12 to 28 ms');
  assert.equal(TIME.glideTv, 240);
  assert.equal(TIME.glideMouse, 400);
});

test('levels: full by default, Tizen 4 starts light, reduced motion forces none, one switch changes it', () => {
  install();
  assert.equal(isTizen4('Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 TV Safari/537.36'), true);
  assert.equal(isTizen4('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/56.0.2924.87 Safari/537.36'), true);
  assert.equal(isTizen4('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36'), false);

  Object.defineProperty(globalThis, 'navigator', { value: { userAgent: 'Chrome/131.0.0.0', language: 'en-US', languages: ['en-US'] }, configurable: true });
  setLevel(null);
  assert.equal(level(), 'full');
  assert.equal(ms('glideTv'), 240);

  Object.defineProperty(globalThis, 'navigator', { value: { userAgent: 'SMART-TV; LINUX; Tizen 4.0 Chrome/56.0', language: 'en-US', languages: ['en-US'] }, configurable: true });
  setLevel(null);
  assert.equal(level(), 'light', 'Tizen 4 starts light');
  assert.equal(ms('glideTv'), 0, 'light has no gliding');
  assert.ok(ms('fade') > 0 && ms('fade') <= 180, 'light keeps short fades');

  setLevel('full');
  assert.equal(level(), 'full', 'switch can turn full on');
  setLevel('light');
  assert.equal(level(), 'light');
  setLevel('none');
  assert.equal(level(), 'none');
  assert.equal(ms('fade'), 0);

  // Reduced motion always wins.
  setLevel('full');
  globalThis.matchMedia = (q) => ({ matches: q.includes('reduced-motion') });
  assert.equal(level(), 'none');
  assert.equal(applyMotion(), 'none');
  assert.equal(document.querySelector('#screen').dataset.motion, 'none');
});

test('Glider glides with transform only, retargets mid-flight on rapid presses, and is off in light/none', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const page = install();
  setLevel('full');
  const a = document.createElement('button');
  const b = document.createElement('button');
  const c = document.createElement('button');
  for (const [btn, left, width] of [[a, 100, 120], [b, 260, 180], [c, 480, 120]]) {
    btn.className = 'btn';
    btn.getBoundingClientRect = () => boxAt(left, 50, width, 60);
    page.screen.append(btn);
  }
  const glider = new Glider();
  glider.move(a, { duration: TIME.glideTv });
  assert.equal((document.animations ?? []).length, 0, 'first focus has nowhere to glide from');

  // Move A -> B: glides with transform only over 240 ms using CURVE.
  glider.move(b, { duration: TIME.glideTv });
  assert.equal(document.animations.length, 1);
  const first = document.animations[0];
  assert.equal(first.options.duration, 240);
  assert.equal(first.options.easing, CURVE);
  assert.deepEqual(Object.keys(first.frames[0]), ['transform']);
  assert.match(first.frames[0].transform, /^translate3d\(-160\.0px, 0\.0px, 0\) scale\(0\.6667, 1\.0000\)$/);
  assert.ok(b.classList.contains('is-gliding'));

  // Rapid next press mid-flight (B -> C): cancels first animation and starts straight from live fill rect!
  glider.fill.getBoundingClientRect = () => boxAt(210, 50, 160, 60);
  glider.move(c, { duration: TIME.glideMouse });
  assert.equal(first.playState, 'idle', 'previous flight cancelled immediately');
  assert.equal(document.animations.length, 2);
  const second = document.animations[1];
  assert.equal(second.options.duration, 400);
  assert.match(second.frames[0].transform, /^translate3d\(-270\.0px, 0\.0px, 0\) scale\(1\.3333, 1\.0000\)$/);
  assert.ok(!b.classList.contains('is-gliding') && c.classList.contains('is-gliding'));

  // After landing, no leftover .glide-fill DOM node or .is-gliding class.
  t.mock.timers.tick(400);
  assert.ok(!c.classList.contains('is-gliding'));
  assert.equal(page.screen.querySelector('.glide-fill'), null);
  assert.ok(c.classList.contains('has-landed'), 'the fill does not fade in a second time after landing');
  glider.move(b);
  assert.ok(!c.classList.contains('has-landed'));

  // A menu over the page: the fill starts there and does not fly in from the page.
  const menu = document.createElement('section');
  menu.className = 'panel';
  page.screen.append(menu);
  const line = document.createElement('button');
  line.className = 'choice';
  line.getBoundingClientRect = () => boxAt(700, 300, 300, 40);
  menu.append(line);
  const flights = document.animations.length;
  glider.move(line);
  assert.equal(document.animations.length, flights);
  glider.move(b);
  assert.equal(document.animations.length, flights, 'nor back');

  // Light and none do not glide at all.
  for (const mode of ['light', 'none']) {
    setLevel(mode);
    const before = document.animations.length;
    glider.move(a);
    glider.move(b);
    assert.equal(document.animations.length, before, mode);
  }
});

test('menus unroll with lines 12 to 28 ms apart in full, fade only in light, nothing in none', () => {
  install();
  const box = document.createElement('div');
  const items = [0, 1, 2, 3].map(() => document.createElement('button'));

  setLevel('full');
  unroll(box, items);
  assert.equal(document.animations.length, 5);
  assert.equal(document.animations[0].target, box);
  assert.equal(document.animations[0].options.easing, CURVE);
  const delays = document.animations.slice(1).map((a) => a.options.delay);
  assert.deepEqual(delays, [0, 20, 40, 60]);
  assert.ok(document.animations.slice(1).every((a) => a.frames[0].transform && a.options.easing === CURVE));

  document.animations = [];
  setLevel('light');
  unroll(box, items);
  assert.equal(document.animations.length, 1, 'light fades the container only, no line stagger');
  assert.equal(document.animations[0].frames[0].transform, undefined);

  document.animations = [];
  setLevel('none');
  unroll(box, items);
  assert.equal(document.animations.length, 0);
});

test('pages and dialogs rise 8px + fade in and leave calmly without blocking, light fades only, none is instant', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const page = install();
  const dlg = document.createElement('section');
  dlg.getBoundingClientRect = () => boxAt(100, 100, 400, 300);
  page.screen.append(dlg);

  setLevel('full');
  riseIn(dlg);
  const arrive = document.animations[0];
  assert.equal(arrive.frames[0].transform, 'translate3d(0, 8px, 0)');
  assert.equal(arrive.options.duration, TIME.arrive);
  assert.equal(arrive.options.easing, CURVE);

  leave(dlg);
  assert.ok(dlg.classList.contains('is-leaving'));
  assert.equal(dlg.getAttribute('aria-hidden'), 'true');
  assert.ok(dlg.isConnected, 'fading out for 150 ms');
  t.mock.timers.tick(TIME.leave);
  assert.equal(dlg.isConnected, false, 'removed after leaving');

  // Light: short fade only, no transform.
  const dlg2 = document.createElement('section');
  dlg2.getBoundingClientRect = () => boxAt(100, 100, 400, 300);
  page.screen.append(dlg2);
  document.animations = [];
  setLevel('light');
  riseIn(dlg2);
  assert.equal(document.animations[0].frames[0].transform, undefined);
  leave(dlg2);
  assert.equal(document.animations[1].frames[1].transform, undefined);
  t.mock.timers.tick(TIME.leave);
  assert.equal(dlg2.isConnected, false);

  // None: instant removal, zero animations.
  const dlg3 = document.createElement('section');
  dlg3.getBoundingClientRect = () => boxAt(100, 100, 400, 300);
  page.screen.append(dlg3);
  document.animations = [];
  setLevel('none');
  riseIn(dlg3);
  leave(dlg3);
  assert.equal(document.animations.length, 0);
  assert.equal(dlg3.isConnected, false);
});

test('a press sinks for at least 120 ms, even for a quick tap or Enter press', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const page = install();
  setLevel('full');
  bindPress(page.screen);
  const btn = document.createElement('button');
  btn.className = 'btn';
  page.screen.append(btn);

  // Quick 20 ms pointer tap still stays pressed for the full 120 ms.
  btn.fire('pointerdown', { button: 0 });
  assert.ok(btn.classList.contains('is-pressed'));
  t.mock.timers.tick(20);
  page.screen.fire('pointerup');
  assert.ok(btn.classList.contains('is-pressed'), 'still sunk after quick release');
  t.mock.timers.tick(99);
  assert.ok(btn.classList.contains('is-pressed'));
  t.mock.timers.tick(1);
  assert.ok(!btn.classList.contains('is-pressed'));

  // Keyboard tap() holds 120 ms too.
  tap(btn);
  assert.ok(btn.classList.contains('is-pressed'));
  t.mock.timers.tick(119);
  assert.ok(btn.classList.contains('is-pressed'));
  t.mock.timers.tick(1);
  assert.ok(!btn.classList.contains('is-pressed'));
});

test('every view reads ?motion=full|light|none and sets data-motion on #screen', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const mode of LEVELS) {
      const page = install({ url: `http://127.0.0.1/?demo=1&trailers=on&view=${view}&motion=${mode}&find=0&profile=alex#/home` });
      await import(`../site/js/main.js?motion=${run++}`);
      assert.equal(page.screen.dataset.motion, mode, `${view} ${mode}`);
    }
  }
});

test('no scattered contradicting curves or raw transitions remain in CSS', () => {
  const cssDir = new URL('../site/css/', import.meta.url).pathname;
  const base = readFileSync(join(cssDir, 'base.css'), 'utf8');
  assert.ok(base.includes(`--ease: ${CURVE};`), 'base.css defines the one curve');

  for (const name of readdirSync(cssDir).filter((f) => f.endsWith('.css'))) {
    const src = readFileSync(join(cssDir, name), 'utf8');
    // Every cubic-bezier in CSS must be the one curve.
    for (const [found] of src.matchAll(/cubic-bezier\([^)]+\)/g)) assert.equal(found, CURVE, `${name}: ${found}`);
    // No raw ease / ease-in / ease-out / ease-in-out keywords in transitions or animations.
    for (const [, val] of src.matchAll(/(?:transition|animation):([^;}]+)/g)) {
      assert.doesNotMatch(val, /(?<!-)\bease(?:-in|-out|-in-out)?\b/, `${name}: ${val}`);
    }
  // No card focus/hover growth.
    assert.doesNotMatch(src, /\.card(?::hover|:focus-visible|\.is-focus)[^{]*\{[^}]*scale\(1\.0/, `${name}: card must never grow`);
  }
});

test('light mode (Tizen 4): swapPage copies nothing and faces do not move', async () => {
  const page = install();
  const view = document.createElement('div');
  view.getBoundingClientRect = () => boxAt(0, 0, 1920, 1080);
  view.append(document.createElement('div'));
  let cloned = 0;
  view.cloneNode = () => { cloned += 1; const g = document.createElement('div'); g.getBoundingClientRect = () => boxAt(0, 0, 1920, 1080); return g; };
  page.screen.append(view);

  setLevel('light');
  swapPage(view);
  assert.equal(cloned, 0, 'swapPage copies nothing in light mode');

  setLevel('full');
  swapPage(view);
  assert.equal(cloned, 1, 'swapPage copies in full mode');

  // Faces do not move in light mode.
  setLevel('light');
  document.animations = [];
  const { Life, roundFace } = await import('../site/js/face.js');
  const face = roundFace('fox');
  page.screen.append(face);
  const life = new Life();
  life.wake(face);
  life.play('nod');
  assert.equal(document.animations.length, 0, 'faces stay still in light mode');
  life.stop();
});
