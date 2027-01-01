import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { Finder } from '../site/js/finder.js';
import { install } from './fake-dom.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };
afterEach(() => { if (typeof document !== 'undefined' && document.watcher) document.watcher = null; });

// A clock that only moves when told to.
function setup({ ms = 20000, finds = true } = {}) {
  const set = { ms, finds };
  const timers = new Set();
  let now = 0;
  const finder = new Finder({
    ms: () => set.ms,
    finds: () => set.finds,
    limits: { atStart: 3, otherwise: 1 },
    later: (fn, t) => { const timer = { fn, at: now + t }; timers.add(timer); return timer; },
    cancel: (timer) => timers.delete(timer),
  });
  const wait = (t) => { now += t; for (const timer of [...timers]) if (timer.at <= now) { timers.delete(timer); timer.fn(); } };
  return { finder, set, timers, wait };
}

test('ordinary searches run one at a time', () => {
  const { finder, timers, wait } = setup();
  finder.start('a', 'focus');
  finder.start('b', 'focus');
  assert.equal(timers.size, 1);
  wait(20000);
  assert.equal(finder.state('a'), 'idle');
  assert.equal(finder.state('b'), 'ready');
});

test('at the start the first three run together, and what is ready is skipped', () => {
  const { finder, timers, wait } = setup();
  finder.mark('b');
  finder.startAll(['a', 'b', 'c', 'd']);
  assert.equal(timers.size, 2);
  assert.equal(finder.state('d'), 'idle');
  wait(20000);
  assert.deepEqual(['a', 'b', 'c', 'd'].map((k) => finder.state(k)), ['ready', 'ready', 'ready', 'idle']);
});

test('an open title page starts at once beside the three and stops none of them', () => {
  const { finder, timers } = setup();
  finder.startAll(['a', 'b', 'c']);
  assert.equal(finder.start('page', 'page'), true);
  assert.equal(timers.size, 4);
  assert.equal(finder.start('other', 'page'), true);
  assert.equal(finder.state('page'), 'idle');
  finder.drop('focus', 'page', 'next', 'play');
  assert.deepEqual(['a', 'b', 'c'].map((k) => finder.state(k)), ['searching', 'searching', 'searching']);
});

test('the search from the opening screen keeps its head start among the three', () => {
  const { finder, wait } = setup();
  finder.only('a');
  wait(15000);
  finder.startAll(['a', 'b']);
  wait(5000);
  assert.equal(finder.state('a'), 'ready');
  assert.equal(finder.state('b'), 'searching');
});

test('the opening screen leaves only one search running', () => {
  const { finder, timers } = setup();
  finder.startAll(['a', 'b', 'c']);
  finder.start('page', 'page');
  finder.only('b');
  assert.equal(timers.size, 1);
  assert.equal(finder.state('b'), 'searching');
  finder.only();
  assert.equal(timers.size, 0);
});

test('a focus search is dropped when focus moves on, a page search is not', () => {
  const { finder, timers } = setup();
  finder.start('a', 'focus');
  finder.drop('focus');
  assert.equal(timers.size, 0);
  finder.start('a', 'page');
  finder.drop('focus');
  assert.equal(finder.state('a'), 'searching');
});

test('a card never pushes aside the search for the open page', () => {
  const { finder } = setup();
  finder.start('page', 'page');
  assert.equal(finder.start('card', 'focus'), false);
  assert.equal(finder.state('page'), 'searching');
  assert.equal(finder.start('other', 'play'), true);
  assert.equal(finder.state('page'), 'idle');
});

test('asking again keeps the head start and the higher rank', () => {
  const { finder, wait } = setup();
  finder.start('a', 'focus');
  wait(15000);
  finder.start('a', 'page');
  finder.drop('focus');
  wait(5000);
  assert.equal(finder.state('a'), 'ready');
});

test('ready, not ready, nothing found, and trying again', () => {
  const { finder, set, wait } = setup({ finds: false });
  const told = [];
  finder.watch((key, state) => told.push([key, state]));
  finder.start('a', 'play');
  assert.equal(finder.state('a'), 'searching');
  wait(20000);
  assert.equal(finder.state('a'), 'none');
  set.finds = true;
  finder.start('a', 'play');
  wait(20000);
  assert.deepEqual(told, [['a', 'none'], ['a', 'ready']]);
  finder.forget('a');
  assert.equal(finder.state('a'), 'idle');
});

test('a search of zero seconds is ready at once', () => {
  const { finder, timers } = setup({ ms: 0 });
  finder.start('a', 'page');
  assert.equal(finder.state('a'), 'ready');
  assert.equal(timers.size, 0);
});

test('phone search gives Genres the same top space under Popular now as between two Home rows, without moving anything else', async () => {
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');
  const desktopCss = readFileSync(new URL('../site/css/desktop.css', import.meta.url), 'utf8');
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');

  // Shares the exact Home .phone .row padding-top rule, scoped to when .search-popular is visible and non-empty.
  assert.match(phoneCss, /\.phone \.row,\s*\.phone \.search-popular:not\(\[hidden\]\):not\(:empty\) \+ \.search-body \{ padding-top: 22px; \}/);
  assert.doesNotMatch(desktopCss, /\.search-popular/);
  assert.doesNotMatch(tvCss, /\.search-popular/);

  const page = install({ url: 'http://127.0.0.1/?demo=1&view=phone&profile=alex#/search' });
  await import('../site/js/main.js?phone-search-gap=1');
  const menu = page.screen.querySelector('.search-menu');
  const popular = menu.querySelector('.search-popular');
  const body = menu.querySelector('.search-body');
  assert.equal(popular.hidden, false, 'Popular now is shown before anything is typed');
  assert.ok(popular.children.length > 0, 'Popular now has content');
  assert.equal(menu.children[menu.children.indexOf(popular) + 1], body, 'Genres body sits directly after Popular now');

  // Typing hides .search-popular so search results do not get the browse gap.
  const input = menu.querySelector('.search-input');
  input.value = 'sun';
  input.fire('input');
  assert.equal(popular.hidden, true, 'Popular now is hidden while searching');
});
