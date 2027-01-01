// The words of the person who watches are there from the first picture on: kept on the device, or waited for a moment.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { startFakeService } from './fake-service.mjs';
import { clearLastLanguage, isLoaded, loadLanguage, rememberLanguage, resetLanguages, speak, tr } from '../site/js/language.js';
import { resetServiceSource } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };
const waitMs = (ms) => new Promise((r) => realTimeout(r, ms));

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  svc.state.langDelayMs = 0;
  svc.state.requests.length = 0;
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
});

const asked = (code) => svc.state.requests.filter((r) => r.path === `/lang/${code}.json`).length;

async function open(extra = []) {
  const page = install({ url: `${svc.origin}/?view=tv`, language: 'de-DE' });
  const token = svc.issueToken('maple');
  page.stored.set('couch-device', JSON.stringify({ token, household: 'maple', images: svc.state.imagesPrefix }));
  for (const [k, v] of extra) page.stored.set(k, v);
  await import(`../site/js/main.js?w28=${run++}`);
  return page;
}

// First of all, because a page of an earlier test would speak along: they share one set of words.
test('words that do not come do not keep the screen away', async () => {
  svc.state.langDelayMs = 2500;
  const page = await open([['couch-lang', 'de']]);
  const until = async (words, ms) => { for (const end = Date.now() + ms; Date.now() < end && !words.test(page.screen.textContent);) await waitMs(10); };
  await until(/Who’s watching\?/, 2000);
  assert.match(page.screen.textContent, /Who’s watching\?/, 'English after a moment');
  await until(/Wer schaut\?/, 6000);
  assert.match(page.screen.textContent, /Wer schaut\?/, 'and its own language as soon as that is there');
});

test('the words of the last language stay on the device, for as long as this is the same release', async () => {
  const page = install({ url: `${svc.origin}/`, language: 'en-US' });
  rememberLanguage('nl');
  assert.equal(await loadLanguage('nl', { release: 7 }), true);
  assert.equal(asked('nl'), 1);
  assert.ok(page.stored.get('couch-words'), 'kept');

  resetLanguages(); // the next visit
  loadLanguage('nl', { release: 7 });
  assert.equal(isLoaded('nl'), true, 'there at once, before any answer could come');
  speak('nl');
  assert.equal(tr('player.endsAt', { time: '21:43' }), 'Klaar om 21:43');
  assert.equal(asked('nl'), 1, 'and not asked for again');

  resetLanguages(); // another release may say things differently
  const later = loadLanguage('nl', { release: 8 });
  assert.equal(isLoaded('nl'), false);
  assert.equal(await later, true);
  assert.equal(asked('nl'), 2);
  assert.equal(JSON.parse(page.stored.get('couch-words')).release, 8);

  clearLastLanguage(); // somebody logs out
  assert.equal(page.stored.get('couch-words') ?? null, null);
});

test('only the last language is kept, and a page without a release number keeps nothing', async () => {
  const page = install({ url: `${svc.origin}/`, language: 'en-US' });
  rememberLanguage('nl');
  await loadLanguage('de', { release: 7 });
  assert.equal(page.stored.get('couch-words') ?? null, null, 'German was only looked at');
  await loadLanguage('nl');
  assert.equal(page.stored.get('couch-words') ?? null, null, 'this page was never published');

  page.stored.set('couch-words', '{oops');
  resetLanguages();
  assert.equal(await loadLanguage('nl', { release: 7 }), true, 'spoiled words are fetched again');
  assert.equal(JSON.parse(page.stored.get('couch-words')).code, 'nl');
});

test('the first screen waits a moment for its language, so nobody sees it in English first', async () => {
  svc.state.langDelayMs = 120;
  const page = await open([['couch-lang', 'de']]);
  const seen = new Set();
  const end = Date.now() + 1500;
  while (Date.now() < end && !/Wer schaut\?/.test(page.screen.textContent)) {
    seen.add(page.screen.textContent.trim());
    page.press?.('ArrowRight'); // somebody is already pressing: nothing may break
    await waitMs(10);
  }
  assert.match(page.screen.textContent, /Wer schaut\?/);
  assert.ok(![...seen].some((text) => /Who’s watching/.test(text)), 'never in English');
});
