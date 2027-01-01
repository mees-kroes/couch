import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { FocusGrid, LiveFocus, ScreenFocus } from '../site/js/focus.js';
import { install } from './fake-dom.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };
afterEach(() => { if (typeof document !== 'undefined' && document.watcher) document.watcher = null; });

const waitMs = (ms = 15) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(check, what, timeoutMs = 4000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

const zones = () => [{ id: 'a', length: 5 }, { id: 'empty', length: 0 }, { id: 'b', length: 3 }, { id: 'c', length: 4 }];
const times = (n, fn) => { for (let i = 0; i < n; i++) fn(); };

test('each row remembers its own position', () => {
  const g = new FocusGrid(zones());
  times(3, () => g.move('right'));
  g.move('down');
  assert.equal(g.zone.id, 'b');
  assert.equal(g.col, 0);
  g.move('right');
  g.move('down');
  g.move('up');
  assert.equal(g.col, 1);
  g.move('up');
  assert.equal(g.zone.id, 'a');
  assert.equal(g.col, 3);
});

test('focus stops at every edge and skips empty rows', () => {
  const g = new FocusGrid(zones());
  assert.equal(g.move('up'), false);
  assert.equal(g.move('left'), false);
  times(9, () => g.move('right'));
  assert.equal(g.col, 4);
  assert.equal(g.move('right'), false);
  times(9, () => g.move('down'));
  assert.equal(g.zone.id, 'c');
  assert.equal(g.move('down'), false);
});

test('a wall keeps the column, and wide keys scale it', () => {
  const g = new FocusGrid([{ id: 'x', length: 6, grid: 'k' }, { id: 'y', length: 3, grid: 'k', stretch: true }]);
  times(5, () => g.move('right'));
  g.move('down');
  assert.equal(g.col, 2);
  g.move('up');
  assert.equal(g.col, 5);
});

test('Back climbs to the top row, then leaves', () => {
  const g = new FocusGrid(zones(), 3, 0);
  assert.equal(g.back(), 'top');
  assert.equal(g.row, 0);
  assert.equal(g.back(), 'leave');
});

test('left at the edge opens the rail on the current page, right closes it', () => {
  const s = new ScreenFocus(new FocusGrid(zones()), { rail: ['me', 'search', 'live'], current: 'search' });
  s.move('right');
  s.move('left');
  assert.equal(s.open, false);
  s.move('left');
  assert.equal(s.open, true);
  assert.equal(s.rail[s.at], 'search');
  s.move('down');
  assert.equal(s.move('down'), false);
  assert.equal(s.rail[s.at], 'live');
  s.move('right');
  assert.equal(s.open, false);
  assert.equal(s.body.zone.id, 'a');
});

test('Back closes the rail first', () => {
  const s = new ScreenFocus(new FocusGrid(zones(), 3), { rail: ['search'] });
  s.move('left');
  assert.equal(s.back(), 'rail');
  assert.equal(s.body.zone.id, 'c');
  assert.equal(s.back(), 'top');
  assert.equal(s.back(), 'leave');
});

test('rows can be replaced under a keyboard without losing the key', () => {
  const g = new FocusGrid([{ id: 'k', length: 13 }, { id: 'r1', length: 4 }, { id: 'r2', length: 4 }]);
  g.goto(0, 7);
  g.truncate(1);
  assert.equal(g.move('down'), false);
  g.append({ id: 'r1', length: 2 });
  assert.equal(g.col, 7);
  assert.equal(g.move('down'), true);
  assert.equal(g.zone.id, 'r1');
});

test('a snapshot survives JSON and restores the position', () => {
  const g = new FocusGrid(zones());
  g.goto(2, 2);
  const h = new FocusGrid(zones());
  h.restore(JSON.parse(JSON.stringify(g.snapshot())));
  assert.equal(h.zone.id, 'b');
  assert.equal(h.col, 2);
});

test('with mixed widths up and down go to the nearest item, and every row still remembers its place', () => {
  const at = (...middles) => (i) => middles[i];
  const g = new FocusGrid([
    { id: 'a', length: 4, grid: 'r', place: at(190, 600, 1010, 1420) },
    { id: 'b', length: 4, grid: 'r', place: at(70, 240, 510, 920) },
    { id: 'c', length: 2, grid: 'r', place: at(190, 600) },
  ]);
  g.goto(0, 1);
  g.move('down');
  assert.equal(g.col, 2);
  g.goto(0, 3);
  g.move('down');
  assert.equal(g.col, 3);
  g.move('down');
  assert.equal(g.col, 1);
  g.move('up');
  assert.equal(g.col, 2);
});

test('LiveFocus: moves across lists, kinds, and a 4-column wall of thousands without DOM', () => {
  const f = new LiveFocus({ lists: 5, kinds: 4, total: 5002, chosenList: 1, chosenKind: 2 });
  assert.equal(f.area, 'wall');
  assert.equal(f.index, 0);
  assert.equal(f.rows, 1251);

  // Up from first row of wall goes to chosen kind chip; up again to chosen list chip.
  assert.equal(f.move('up'), true);
  assert.equal(f.area, 'kinds');
  assert.equal(f.kindCol, 2);
  assert.equal(f.move('left'), true);
  assert.equal(f.kindCol, 1);
  assert.equal(f.move('up'), true);
  assert.equal(f.area, 'lists');
  assert.equal(f.listCol, 1);
  assert.equal(f.move('up'), false);

  // Down goes lists -> chosen kind -> first tile of wall.
  assert.equal(f.move('right'), true);
  assert.equal(f.listCol, 2);
  assert.equal(f.move('down'), true);
  assert.equal(f.area, 'kinds');
  assert.equal(f.kindCol, 2);
  assert.equal(f.move('down'), true);
  assert.equal(f.area, 'wall');
  assert.equal(f.index, 0);

  // Walk deep into the wall and onto a partial last row (5002 -> last row has 2 tiles: 5000, 5001).
  f.gotoWall(4999);
  assert.equal(f.wallRow, 1249);
  assert.equal(f.wallCol, 3);
  assert.equal(f.move('right'), false);
  assert.equal(f.move('down'), true);
  assert.equal(f.wallRow, 1250);
  assert.equal(f.wallCol, 1);
  assert.equal(f.index, 5001);
  assert.equal(f.move('down'), false);
  assert.equal(f.move('right'), false);
});

test('LiveFocus: skips hidden kinds row, Back goes wall -> chosen list -> leave, ScreenFocus opens rail at left edge', () => {
  const f = new LiveFocus({ lists: 3, kinds: 0, total: 10, chosenList: 2 });
  assert.equal(f.area, 'wall');
  f.gotoWall(6);
  assert.equal(f.back(), 'lists');
  assert.equal(f.area, 'lists');
  assert.equal(f.listCol, 2);
  assert.equal(f.back(), 'leave');

  // Down from lists with no kinds goes directly into tiles, Up returns to chosen list.
  assert.equal(f.move('down'), true);
  assert.equal(f.area, 'wall');
  assert.equal(f.index, 0);
  assert.equal(f.move('up'), true);
  assert.equal(f.area, 'lists');
  assert.equal(f.listCol, 2);

  // Left at column 0 in wall or chips opens rail via ScreenFocus.
  const s = new ScreenFocus(f, { rail: ['home', 'live'], current: 'live' });
  f.gotoWall(5);
  assert.equal(s.move('left'), true);
  assert.equal(s.open, false);
  assert.equal(f.wallCol, 0);
  assert.equal(s.move('left'), true);
  assert.equal(s.open, true);
  assert.equal(s.rail[s.at], 'live');
  assert.equal(s.back(), 'rail');
  assert.equal(s.open, false);
  assert.equal(s.back(), 'lists');
  assert.equal(s.back(), 'leave');
});

test('LiveFocus: snapshot/restore and set() clamp cleanly when counts shrink', () => {
  const f = new LiveFocus({ lists: 4, kinds: 3, total: 100, chosenList: 2, chosenKind: 1 });
  f.gotoWall(47);
  const snap = JSON.parse(JSON.stringify(f.snapshot()));
  const g = new LiveFocus({ lists: 4, kinds: 3, total: 100 });
  g.restore(snap);
  assert.equal(g.area, 'wall');
  assert.equal(g.index, 47);

  g.set({ total: 10, kinds: 0 });
  assert.equal(g.area, 'wall');
  assert.equal(g.index, 9);

  g.set({ total: 0 });
  assert.equal(g.area, 'lists');
  assert.equal(g.listCol, 2);
});

test('phone never shows a focus ring on open or restore until a keyboard key moves focus', async () => {
  // Every :focus-visible rule for .phone requires .phone.is-keys (or resets .phone:not(.is-keys)), and .desk stays as light as before.
  for (const file of ['base.css', 'phone.css', 'live.css', 'more.css']) {
    const css = readFileSync(new URL(`../site/css/${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(css, /:is\(\.desk,\s*\.phone\.is-keys\)/, `${file}: laptop must not inherit .phone.is-keys weight`);
    for (const [, selector] of css.matchAll(/^([^{}@\n]+)\{/gm)) {
      if (!/:focus-visible/.test(selector)) continue;
      for (const part of selector.split(/,(?![^()]*\))/)) {
        if (/:focus-visible/.test(part) && /\.phone\b/.test(part)) {
          assert.match(part, /\.phone(?:\.is-keys\b|:not\(\.is-keys\))/, `${file}: .phone :focus-visible must check .is-keys (${part.trim()})`);
        }
      }
    }
  }
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  assert.match(baseCss, /\.desk :is\([^)]*\.setting[^)]*\):focus-visible,\s*\.phone\.is-keys :is\([^)]*\.setting[^)]*\):focus-visible/);
  const moreCss = readFileSync(new URL('../site/css/more.css', import.meta.url), 'utf8');
  assert.match(moreCss, /\.btn-watched\.is-watched-on:focus-visible \.icon \{ background: #000; color: #fff; \}/);
  assert.match(moreCss, /\.phone:not\(\.is-keys\) \.btn-watched\.is-watched-on:focus-visible \.icon \{ background: #fff; color: #1c1c1c; \}/);

  // Simulate reloading onto the own page with the last setting (Look for updates) remembered.
  const first = install({ url: 'http://127.0.0.1/?demo=1&view=phone&profile=alex#/settings' });
  await import('../site/js/main.js?phone-focus=1');
  await waitUntil(() => first.screen.querySelectorAll('.setting').length > 0, 'settings lines on first load');
  const lines = first.screen.querySelectorAll('.setting');
  const session = {
    profileId: 'alex',
    stack: [
      { route: { name: 'home' }, snap: null },
      { route: { name: 'settings' }, snap: { view: 'phone', setting: lines.length } },
    ],
    titleId: null,
    at: Date.now(),
  };

  const reloaded = install({ url: 'http://127.0.0.1/?demo=1&view=phone', session });
  await import('../site/js/main.js?phone-focus=2');
  await waitUntil(() => reloaded.screen.querySelectorAll('.setting').length === lines.length, 'settings lines after reload');
  const phone = reloaded.screen.querySelector('.phone');
  const restoredLines = reloaded.screen.querySelectorAll('.setting');
  assert.equal(document.activeElement, restoredLines[restoredLines.length - 1], 'screen reader focus stays on the same line');
  assert.equal(phone.classList.contains('is-keys'), false, 'no visible focus box on reload before a keyboard is used');

  reloaded.press('Tab');
  assert.equal(phone.classList.contains('is-keys'), true, 'Tab turns visible focus on');

  phone.fire('pointerdown');
  assert.equal(phone.classList.contains('is-keys'), false, 'touching the screen turns visible focus off again');

  reloaded.press('ArrowDown');
  assert.equal(phone.classList.contains('is-keys'), true, 'arrow keys also turn visible focus on');
});
