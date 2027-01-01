// An address typed or pasted into an open page opens that screen; the browser's own Back button still goes one step back.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { install } from './fake-dom.mjs';

// The page's own clocks may not keep the test alive.
const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const flush = async (rounds = 40) => { for (let i = 0; i < rounds; i++) await new Promise((r) => setImmediate(r)); };
// Where the page stands, as it remembers it for the next visit.
const open = (page) => JSON.parse(page.stored.get('couch-preview-session')).stack.map(({ route }) => route.id ?? route.name);

test('a pasted address opens that screen, and Back goes home from there', async () => {
  const page = install({ url: 'http://127.0.0.1/?demo=1&view=desktop&profile=alex#/title/sintel' });
  await import('../site/js/main.js');
  await flush();
  assert.deepEqual(open(page), ['home', 'sintel']);

  // Another address in the same tab.
  location.hash = '#/title/charge';
  page.window.fire('popstate');
  await flush();
  assert.deepEqual(open(page), ['home', 'charge'], 'the pasted title is open, with Home under it');

  // The Back button: the address is the same one, so this is a step back.
  page.window.fire('popstate');
  await flush();
  assert.deepEqual(open(page), ['home']);

  // An address that leads nowhere is no reason to open anything: it counts as Back, as before.
  location.hash = '#/history';
  page.window.fire('popstate');
  location.hash = '#/title/no-such-film';
  page.window.fire('popstate');
  await flush();
  assert.deepEqual(open(page), ['home']);

  location.hash = '#/search';
  page.window.fire('popstate');
  await flush();
  assert.deepEqual(open(page), ['home', 'search']);
  location.hash = '#/home';
  page.window.fire('popstate');
  await flush();
  assert.deepEqual(open(page), ['home'], 'the address of Home leaves nothing under it');
});
