// 20 languages with lazy JSON loading (incl. /t56/ and COUCH_BASE), modulepreload freshness, and phone search 8 genres.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { modulePreloads, updateIndexHtml } from '../scripts/preload.mjs';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, startFakeService } from './fake-service.mjs';
import { enableDemo } from '../site/js/demo.js';
import { isLoaded, languages, lastLanguage, loadLanguage, resetLanguages } from '../site/js/language.js';
import { resetServiceSource } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeout = 3000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (fn()) return;
    await waitMs(10);
  }
  throw new Error('timed out waiting for condition');
}

let svc;
let run = 0;

before(async () => {
  svc = await startFakeService();
});

after(async () => {
  await svc.close();
});

beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
});

function deviceEntries(household = 'maple', extra = []) {
  const token = svc.issueToken(household);
  return [
    ['couch-device', JSON.stringify({ token, household, images: svc.state.imagesPrefix })],
    ...extra,
  ];
}

async function openApp(path, { storedEntries = [], language = 'en-US', couchBase } = {}) {
  const page = install({ url: `${svc.origin}${path}`, language, couchBase });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?p15=${run++}`);
  return page;
}

test('1a. English first visit loads zero JSON files; remembered language loads in parallel with first service request', async () => {
  const enPage = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => enPage.screen.querySelectorAll('.person').length === 2);
  await waitMs(30);
  const enLangReqs = svc.state.requests.filter((r) => r.path.includes('/lang/'));
  assert.equal(enLangReqs.length, 0, 'English is built in and fetches no JSON file');
  assert.equal(enPage.screen.getAttribute('lang'), 'en');
  assert.match(enPage.screen.textContent, /Who’s watching\?/);

  // Next visit remembers German ("couch-lang": "de") and starts fetching /lang/de.json alongside /api/profiles.
  resetLanguages();
  svc.state.requests.length = 0;
  const dePage = await openApp('/?view=tv', {
    storedEntries: deviceEntries('maple', [['couch-lang', 'de']]),
  });
  // Before even awaiting profiles, the /lang/de.json fetch has already been dispatched!
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/lang/de.json'));
  const langIdx = svc.state.requests.findIndex((r) => r.path === '/lang/de.json');
  const profIdx = svc.state.requests.findIndex((r) => r.path === '/api/profiles');
  assert.ok(langIdx >= 0 && profIdx >= 0, 'both language JSON and /api/profiles were requested');
  assert.ok(langIdx <= profIdx + 1, 'language JSON starts at once alongside first service request');

  await waitUntil(() => dePage.screen.querySelectorAll('.person').length === 2);
  assert.ok(isLoaded('de'));
  // Only English and German are loaded, never the other 18 languages.
  assert.equal(isLoaded('pl'), false);
  assert.equal(isLoaded('fr'), false);
  const loadedPaths = svc.state.requests.filter((r) => r.path.includes('/lang/')).map((r) => r.path);
  assert.deepEqual(loadedPaths, ['/lang/de.json']);
});

test('1b. Switching language in Settings fetches only that JSON, updates UI, remembers couch-lang, and clears on disconnect', async () => {
  const page = await openApp('/?view=desktop#/settings', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.setting').length >= 5);
  assert.equal(svc.state.requests.filter((r) => r.path.includes('/lang/')).length, 0);

  // Open Language picker -> all known languages listed by native name.
  page.screen.querySelectorAll('.setting')[0].click();
  const buttons = page.screen.querySelector('.ask-buttons').querySelectorAll('button');
  assert.equal(buttons.length, languages().length);
  const polishBtn = buttons.find((b) => b.textContent === 'Polski');
  assert.ok(polishBtn, 'Polski is listed by its own name');
  polishBtn.click();

  await waitUntil(() => page.screen.getAttribute('lang') === 'pl' && svc.state.lastSettingsPut?.language === 'pl');
  assert.equal(page.screen.querySelectorAll('.setting')[0].textContent, 'JęzykPolski');
  assert.equal(lastLanguage(), 'pl');
  assert.deepEqual(
    svc.state.requests.filter((r) => r.path.includes('/lang/')).map((r) => r.path),
    ['/lang/pl.json'],
    'only pl.json was fetched',
  );

  // Switch to Romanian -> fetches only ro.json too.
  page.screen.querySelectorAll('.setting')[0].click();
  page.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Română').click();
  await waitUntil(() => page.screen.getAttribute('lang') === 'ro' && svc.state.lastSettingsPut?.language === 'ro');
  assert.equal(page.screen.querySelectorAll('.setting')[0].textContent, 'LimbăRomână');
  assert.equal(lastLanguage(), 'ro');

  // Logging out clears the remembered language too.
  page.screen.querySelector('.me-logout').click();
  page.screen.querySelector('.ask-buttons').querySelectorAll('button')[0].click();
  await waitUntil(() => page.screen.querySelector('.connect'));
  assert.equal(lastLanguage(), null, 'logging out forgets couch-lang');
});

test('1c. Failed language fetch falls back silently to English with zero error; /t56/ and COUCH_BASE load JSON cleanly', async () => {
  // 404 language JSON -> stays on English, no error on screen.
  svc.state.failLangs.add('fi');
  const failPage = await openApp('/?view=tv', {
    storedEntries: deviceEntries('maple', [['couch-lang', 'fi']]),
    language: 'fi-FI',
  });
  await waitUntil(() => failPage.screen.querySelectorAll('.person').length === 2);
  await waitMs(30);
  assert.equal(failPage.screen.getAttribute('lang'), 'en');
  assert.equal(isLoaded('fi'), false);
  assert.match(failPage.screen.textContent, /Who’s watching\?/);
  assert.equal(failPage.screen.querySelector('.away-bar'), null, 'no error banner for missing language');

  // Converted build under /t56/: the words lie next to that folder, and are asked for there at once.
  resetLanguages();
  svc.state.requests.length = 0;
  const t56Page = await openApp('/t56/?view=tv&lang=de', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => t56Page.screen.getAttribute('lang') === 'de');
  const t56Reqs = svc.state.requests.filter((r) => r.path.includes('/lang/')).map((r) => r.path);
  assert.deepEqual(t56Reqs, ['/lang/de.json']);
  assert.match(t56Page.screen.textContent, /Wer schaut\?/);

  // Packaged shell (file:// with window.COUCH_BASE) loads from ${COUCH_BASE}/lang/sv.json.
  resetLanguages();
  svc.state.requests.length = 0;
  install({ url: 'file:///app/index.html', couchBase: svc.origin });
  const loaded = await loadLanguage('sv');
  assert.equal(loaded, true);
  assert.ok(isLoaded('sv'));
  // The page before this one may still be asking for its own words.
  assert.deepEqual(svc.state.requests.filter((r) => r.path.endsWith('sv.json')).map((r) => r.path), ['/lang/sv.json']);
});

test('2. scripts/preload.mjs covers every static module for the first page and catches stale index.html', () => {
  const preloads = modulePreloads();
  assert.ok(preloads.includes('js/main.js'));
  assert.ok(preloads.includes('js/plurals.js'));
  assert.ok(preloads.includes('lang/index.js'));
  assert.ok(!preloads.includes('js/demo.js'), 'demo.js is dynamic and never preloaded');
  assert.ok(!preloads.includes('js/old.js'), 'old.js is nomodule and never preloaded');
  assert.ok(!preloads.some((p) => p.startsWith('data/')), 'sample data is never preloaded');
  assert.ok(!preloads.some((p) => p.endsWith('.json')), 'language JSON files are fetched on demand');

  const html = readFileSync(new URL('../site/index.html', import.meta.url), 'utf8');
  assert.equal(html, updateIndexHtml(html));
  assert.ok(html.includes('manifest.webmanifest'));
  assert.ok(html.includes('assets/icon-180.png'));
  assert.ok(html.includes('<script nomodule src="js/old.js"></script>'));

  // Removing one modulepreload line makes the check detect drift.
  const stale = html.replace('<link rel="modulepreload" href="js/plurals.js">\n', '');
  assert.notEqual(stale, updateIndexHtml(stale));
});

test('3. Phone search shows 8 genres (4 even rows of 2) while desktop keeps 9, in both real service and ?demo=1', async () => {
  svc.state.searchGenres = [
    { genre: 'action', face: 'movie-2001' },
    { genre: 'comedy', face: 'movie-2004' },
    { genre: 'crime', face: 'series-2002' },
    { genre: 'drama', face: 'movie-2003' },
    { genre: 'fantasy', face: 'movie-2001' },
    { genre: 'mystery', face: 'series-2005' },
    { genre: 'sci-fi', face: 'series-2005' },
    { genre: 'thriller', face: 'movie-2003' },
    { genre: 'western', face: 'movie-2004' },
  ];

  // Real service: phone shows 8, desktop shows 9.
  const phone = await openApp('/?view=phone#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelectorAll('.genre').length > 0);
  assert.equal(phone.screen.querySelectorAll('.genre').length, 8, 'phone search shows 8 genres (even pairs)');

  const desk = await openApp('/?view=desktop#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => desk.screen.querySelectorAll('.genre').length > 0);
  assert.equal(desk.screen.querySelectorAll('.genre').length, 9, 'desktop search keeps all 9 genres');

  // Demo mode (?demo=1, GENRE_TILES = 9): phone shows 8, desktop & TV keep 9.
  enableDemo();
  const demoPhone = install({ url: 'http://127.0.0.1/?demo=1&view=phone&profile=alex#/search' });
  await import(`../site/js/main.js?p15=${run++}`);
  assert.equal(demoPhone.screen.querySelectorAll('.genre').length, 8, 'demo phone search shows 8 genres');

  const demoDesk = install({ url: 'http://127.0.0.1/?demo=1&view=desktop&profile=alex#/search' });
  await import(`../site/js/main.js?p15=${run++}`);
  assert.equal(demoDesk.screen.querySelectorAll('.genre').length, 9, 'demo desktop search keeps 9 genres');
});

test('1d. Connecting a new device with a non-English browser language loads that language cleanly', async () => {
  const page = await openApp('/?view=desktop', { language: 'es-ES' });
  await waitUntil(() => page.screen.getAttribute('lang') === 'es');
  assert.match(page.screen.textContent, /Introduce el código de tu hogar/);

  const input = page.screen.querySelector('.connect-input');
  input.value = FAMILY_CODE;
  input.fire('input');
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  assert.ok(svc.state.requests.some((r) => r.path === '/lang/es.json'));
});
