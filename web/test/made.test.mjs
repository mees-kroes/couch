// The line on the About page that says who made Couch.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { MADE } from '../site/js/about.js';
import { install } from './fake-dom.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

test('About says who made Couch and where it lives, on a TV, a laptop and a phone', async () => {
  assert.match(MADE.name, /^\p{L}+ \p{L}+$/u);
  assert.match(MADE.where, /^github\.com\/[\w-]+\/couch$/);
  let run = 0;
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = install({ url: `http://127.0.0.1/?demo=1&view=${view}&chrome=0&lang=en&find=0&profile=alex#/about` });
    await import(`../site/js/main.js?made=${run++}`);
    const until = Date.now() + 4000;
    const line = () => page.screen.querySelector('.about-made');
    while (!line() && Date.now() < until) await new Promise((r) => { realTimeout(r, 15); });
    assert.equal(line()?.textContent, `Made by ${MADE.name} \n${MADE.where}`, view);
  }
});

test('every language has the line, with both the name and the place', () => {
  const folder = new URL('../site/lang/', import.meta.url);
  const files = readdirSync(folder).filter((f) => f.endsWith('.json'));
  assert.ok(files.length >= 20);
  for (const file of files) {
    const line = JSON.parse(readFileSync(new URL(file, folder), 'utf8')).text['about.made'];
    assert.match(line ?? '', /\{name\} \{where\}$/, file);
  }
});
