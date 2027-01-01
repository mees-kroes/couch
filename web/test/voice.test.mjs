// Voice search tests: voice.js module, TV search (auto-listen, partial throttle, final focus,
// remote keys on first press, silence/refused/failed, back from film, older app, logbook privacy),
// phone mic button, and desktop/browser unchanged.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { resetBridge } from '../site/js/bridge.js';
import { diary } from '../site/js/diary.js';
import { resetLanguages } from '../site/js/language.js';
import { resetServiceSource } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { canListen, listen, resetVoice, stopListening } from '../site/js/voice.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeout = 3000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error('timed out waiting for condition');
}

function makeFakeAndroid({ available = true, withVoice = true } = {}) {
  const calls = { canListen: 0, listen: [], stopListening: 0 };
  const bridge = {
    calls,
    abilities: () => JSON.stringify({ containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    load() {},
    play() {},
    pause() {},
    seek() {},
    stop() {},
    setAudioTrack() {},
    setSubtitleTrack() {},
    setExternalSubtitle() {},
    setVolume() {},
    setMuted() {},
    exit() {},
    openServerSettings() {},
  };
  if (withVoice) {
    bridge.canListen = () => { calls.canListen += 1; return available; };
    bridge.listen = (lang) => { calls.listen.push(lang); };
    bridge.stopListening = () => { calls.stopListening += 1; };
  }
  return bridge;
}

function emitVoice(payload) {
  assert.equal(typeof globalThis.__couchPlayerDispatch, 'function', '__couchPlayerDispatch must be installed');
  globalThis.__couchPlayerDispatch('voice', payload);
}

let svc;
let seq = 0;

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

async function openApp(path, { android = undefined, storedEntries = [], demo = false } = {}) {
  const page = install({ url: `${svc.origin}${path}` });
  if (android !== undefined) globalThis.CouchAndroid = android;
  else delete globalThis.CouchAndroid;
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?voice=${seq++}`);
  if (!demo) await waitUntil(() => page.screen.querySelector('.tv, .phone, .desk'));
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  svc.state.away = false;
  resetVoice();
  resetBridge();
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null });
  delete globalThis.CouchAndroid;
});

test('1. voice.js works without DOM and is completely inert outside the app or in an older app without voice methods', () => {
  // Outside the app
  delete globalThis.CouchAndroid;
  assert.equal(canListen(), false);
  assert.equal(listen('nl', () => { throw new Error('should not fire'); }), false);
  stopListening(); // safe no-op

  // Older Android app (has load/play/abilities, lacks canListen/listen/stopListening)
  globalThis.CouchAndroid = makeFakeAndroid({ withVoice: false });
  assert.equal(canListen(), false);
  assert.equal(listen('nl', () => { throw new Error('should not fire'); }), false);
  stopListening();

  // Modern Android app where canListen() is false
  globalThis.CouchAndroid = makeFakeAndroid({ available: false, withVoice: true });
  assert.equal(canListen(), false);
  assert.equal(listen('nl', () => {}), false);
  assert.equal(globalThis.CouchAndroid.calls.listen.length, 0);

  // Modern Android app where canListen() is true
  const android = makeFakeAndroid({ available: true, withVoice: true });
  globalThis.CouchAndroid = android;
  assert.equal(canListen(), true);
  const events = [];
  assert.equal(listen('nl', (e) => events.push(e)), true);
  assert.deepEqual(android.calls.listen, ['nl']);
  emitVoice({ state: 'listening' });
  emitVoice({ state: 'heard', text: 'ch', final: false });
  emitVoice({ state: 'heard', text: 'charge', final: true });
  // Late error after final is ignored
  emitVoice({ state: 'off', why: 'failed' });
  assert.deepEqual(events, [
    { state: 'listening' },
    { state: 'heard', text: 'ch', final: false },
    { state: 'heard', text: 'charge', final: true },
  ]);
});

test('2. TV: opening Search listens once, breathes only when open, follows partials (<= 2/s), and puts remote on first result after final words', async () => {
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/home', { android, demo: true });
  await waitUntil(() => page.screen.querySelector('.rail'));

  // Open Search from the menu rail (Left opens rail on Home, Down to Search, Enter opens Search)
  page.press('ArrowLeft');
  page.press('ArrowDown');
  page.press('Enter');

  assert.equal(android.calls.listen.length, 1, 'opening Search from menu listens once');
  assert.equal(android.calls.listen[0], 'en');

  const fieldBox = page.screen.querySelector('.tv-field');
  const fieldInput = page.screen.querySelector('.tv-field-input');
  const micBtn = page.screen.querySelector('.voice-btn');
  assert.ok(micBtn, 'mic button is present at left of search line');
  assert.equal(fieldInput.getAttribute('placeholder'), 'Say what you want to see');
  assert.ok(fieldBox.classList.contains('is-empty'), 'prompt is quiet before words arrive');
  assert.equal(micBtn.classList.contains('is-listening'), false, 'icon does not breathe before microphone is really open');
  assert.equal(micBtn.querySelector('.icon-mic-on'), null, 'icon is outline before microphone is open');

  // Microphone opens
  emitVoice({ state: 'listening' });
  assert.equal(micBtn.classList.contains('is-listening'), true, 'icon breathes softly once microphone is open');
  assert.ok(micBtn.querySelector('.icon-mic-on'), 'icon switches to filled form while listening');

  // Rapid partial results: words appear in white at once, results follow at most twice a second
  emitVoice({ state: 'heard', text: 'ch', final: false });
  assert.equal(fieldInput.value, 'ch');
  assert.equal(fieldBox.classList.contains('is-empty'), false, 'heard words appear in white');
  await waitUntil(() => page.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'charge'));

  // Rapid subsequent partials within 500ms update text immediately without re-searching faster than 2/s
  emitVoice({ state: 'heard', text: 'cha', final: false });
  emitVoice({ state: 'heard', text: 'charge', final: false });
  assert.equal(fieldInput.value, 'charge');

  // Final result: stops listening, puts remote on the first result so OK opens it!
  emitVoice({ state: 'heard', text: 'charge', final: true });
  assert.equal(micBtn.classList.contains('is-listening'), false);
  assert.equal(micBtn.querySelector('.icon-mic-on'), null);
  const firstResult = focused(page);
  assert.ok(firstResult?.classList.contains('card'), 'remote stands on the first result');
  assert.equal(firstResult.dataset.id, 'charge');

  // Pressing OK opens the film!
  page.press('Enter');
  await waitUntil(() => page.screen.querySelector('.btn-main'));
  assert.equal(android.calls.listen.length, 1, 'still only listened once');

  // Going back to Search from a film does NOT start listening again!
  page.press('Escape');
  await waitUntil(() => page.screen.querySelector('.search-menu'));
  assert.equal(android.calls.listen.length, 1, 'back from a film does not start listening again');
});

test('3. TV: no-result final voice search puts remote on mic button and keeps words; pressing OK retries', async () => {
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/search', { android, demo: true });
  assert.equal(android.calls.listen.length, 1);

  emitVoice({ state: 'listening' });
  emitVoice({ state: 'heard', text: 'zzzznothing', final: true });

  const fieldBox = page.screen.querySelector('.tv-field');
  const fieldInput = page.screen.querySelector('.tv-field-input');
  const micBtn = page.screen.querySelector('.voice-btn');
  assert.equal(fieldInput.value, 'zzzznothing', 'line keeps the words when nothing was found');
  assert.equal(fieldBox.classList.contains('is-empty'), false);
  assert.equal(focused(page), micBtn, 'remote stands on the microphone button when there are no results');

  // Pressing OK on the mic button tries listening again
  page.press('Enter');
  assert.equal(android.calls.listen.length, 2, 'OK on mic button starts listening again');
});

test('4. TV: any remote key ends listening AND does what it always does on the first press; Left from field reaches mic', async () => {
  // Case A: ArrowLeft ends listening AND moves from field to mic button on the first press
  const android1 = makeFakeAndroid({ available: true, withVoice: true });
  const page1 = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/search', { android: android1, demo: true });
  emitVoice({ state: 'listening' });
  const field1 = page1.screen.querySelector('.tv-field');
  assert.equal(focused(page1), field1);
  assert.equal(field1.classList.contains('is-open'), false, 'keyboard does not auto-open while voice is listening');
  page1.press('ArrowLeft');
  assert.equal(android1.calls.stopListening, 1, 'ArrowLeft ends listening');
  assert.equal(focused(page1), page1.screen.querySelector('.voice-btn'), 'ArrowLeft moves from field to mic on the first press');
  assert.equal(page1.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search', 'line quietly returns to Search');

  // Case B: Enter (OK) on field ends listening AND opens the OS keyboard on the first press
  const android2 = makeFakeAndroid({ available: true, withVoice: true });
  const page2 = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/search', { android: android2, demo: true });
  emitVoice({ state: 'listening' });
  page2.press('Enter');
  assert.equal(android2.calls.stopListening, 1, 'Enter ends listening');
  assert.equal(page2.screen.querySelector('.tv-field').classList.contains('is-open'), true, 'Enter opens the keyboard on the first press');
  assert.equal(document.activeElement, page2.screen.querySelector('.tv-field-input'));

  // Case C: Back ends listening AND leaves Search on the first press
  const android3 = makeFakeAndroid({ available: true, withVoice: true });
  const page3 = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/home', { android: android3, demo: true });
  page3.press('ArrowLeft');
  page3.press('ArrowDown');
  page3.press('Enter');
  assert.equal(android3.calls.listen.length, 1);
  emitVoice({ state: 'listening' });
  page3.press('Escape');
  assert.equal(android3.calls.stopListening, 1, 'Back ends listening');
  assert.equal(page3.screen.querySelector('.search-menu'), null, 'Back leaves Search on the first press');
});

test('5. TV: silence, refused, and failed quietly restore Search with no error; refused once stops auto-listen until mic button is pressed', async () => {
  // Silence
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/search', { android, demo: true });
  emitVoice({ state: 'listening' });
  emitVoice({ state: 'off', why: 'silence' });
  assert.equal(page.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search');
  assert.equal(page.screen.querySelector('.notice'), null, 'no error notice on silence');
  assert.equal(focused(page), page.screen.querySelector('.tv-field'), 'remote stays on the field');

  // Failed
  page.press('ArrowLeft');
  page.press('Enter');
  assert.equal(android.calls.listen.length, 2);
  emitVoice({ state: 'off', why: 'failed' });
  assert.equal(page.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search');
  assert.equal(page.screen.querySelector('.notice'), null, 'no error notice on failed');

  // Refused once -> next open of Search does NOT auto-listen; only mic button asks
  page.press('Enter');
  assert.equal(android.calls.listen.length, 3);
  emitVoice({ state: 'off', why: 'refused' });
  assert.equal(page.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search');
  assert.equal(page.screen.querySelector('.notice'), null, 'no error notice on refused');

  // Leave Search and open Search again from the menu
  page.press('Escape');
  await waitUntil(() => !page.screen.querySelector('.search-menu'));
  page.press('ArrowLeft');
  page.press('ArrowDown');
  page.press('Enter');
  await waitUntil(() => page.screen.querySelector('.search-menu'));
  assert.equal(android.calls.listen.length, 3, 'refused once: opening Search does NOT ask again by itself');
  assert.equal(page.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search');

  // Pressing the mic button explicitly DOES ask again
  page.press('ArrowLeft');
  page.press('Enter');
  assert.equal(android.calls.listen.length, 4, 'pressing mic button still asks');
});

test('6. TV & Phone: older app without voice functions (or browser) shows no mic button and changes nothing', async () => {
  const oldAndroid = makeFakeAndroid({ withVoice: false });
  const tvPage = await openApp('/?demo=1&view=tv&chrome=0&profile=alex#/search', { android: oldAndroid, demo: true });
  assert.equal(tvPage.screen.querySelector('.voice-btn'), null, 'no mic button on TV in older app');
  assert.equal(tvPage.screen.querySelector('.tv-field-input').getAttribute('placeholder'), 'Search');
  assert.equal(focused(tvPage), tvPage.screen.querySelector('.tv-field'));
  assert.equal(tvPage.screen.querySelector('.tv-field').classList.contains('is-open'), true, 'no voice -> keyboard opens at once');

  const phonePage = await openApp('/?demo=1&view=phone&chrome=0&profile=alex#/search', { android: oldAndroid, demo: true });
  assert.equal(phonePage.screen.querySelector('.voice-btn'), null, 'no mic button on phone in older app');
  assert.equal(phonePage.screen.querySelector('.search-field'), null, 'phone search field unchanged without voice');

  // Desktop/laptop: never gets a mic button even if CouchAndroid were present
  const deskPage = await openApp('/?demo=1&view=desktop&chrome=0&profile=alex#/search', { android: makeFakeAndroid({ available: true, withVoice: true }), demo: true });
  assert.equal(deskPage.screen.querySelector('.voice-btn'), null, 'desktop never shows mic button');
});

test('7. Words are NEVER written to the logbook (diary.js); only step search.voice with heard/silence/refused/failed', async () => {
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?view=tv&chrome=0#/search', { android, storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelector('.search-menu'));

  const secretPhrase = 'secretfamilymovietitle';
  emitVoice({ state: 'listening' });
  emitVoice({ state: 'heard', text: 'secretfamily', final: false });
  emitVoice({ state: 'heard', text: secretPhrase, final: true });
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/search' && r.query.q === secretPhrase));

  // Trigger silence, failed, refused via mic button too
  const micBtn = page.screen.querySelector('.voice-btn');
  micBtn.click();
  emitVoice({ state: 'off', why: 'silence' });
  micBtn.click();
  emitVoice({ state: 'off', why: 'failed' });
  micBtn.click();
  emitVoice({ state: 'off', why: 'refused' });

  const entries = diary.entries();
  const serialized = JSON.stringify(entries);
  assert.equal(serialized.includes(secretPhrase), false, 'spoken words must NEVER appear in diary');
  assert.equal(serialized.includes('secretfamily'), false, 'partial spoken words must NEVER appear in diary');

  const voiceSteps = entries.filter((e) => e.kind === 'step' && e.what === 'search.voice');
  assert.deepEqual(
    voiceSteps.map((e) => e.id),
    ['heard', 'silence', 'failed', 'refused'],
    'diary records only search.voice with heard, silence, failed, refused',
  );
});

test('8. Phone: mic button at right end when empty, never auto-listens, blurs keyboard, fills field & results, hides when non-empty', async () => {
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?demo=1&view=phone&chrome=0&profile=alex#/search', { android, demo: true });

  const input = page.screen.querySelector('.search-input');
  const micBtn = page.screen.querySelector('.voice-btn');
  assert.ok(input && micBtn, 'phone search has input and mic button');
  assert.equal(android.calls.listen.length, 0, 'never starts listening by itself on a phone');
  assert.equal(micBtn.hidden, false, 'mic button visible while field is empty');

  // Focus input (simulating open on-screen keyboard), then tap mic button -> keyboard closes (blur)
  input.focus();
  assert.equal(document.activeElement, input);
  micBtn.click();
  assert.notEqual(document.activeElement, input, 'on-screen keyboard closes while listening');
  assert.equal(android.calls.listen.length, 1);

  emitVoice({ state: 'listening' });
  assert.equal(micBtn.classList.contains('is-listening'), true);
  assert.ok(micBtn.querySelector('.icon-mic-on'));

  // Partial & final words appear in the field and results follow
  emitVoice({ state: 'heard', text: 'ch', final: false });
  assert.equal(input.value, 'ch');
  emitVoice({ state: 'heard', text: 'charge', final: true });
  assert.equal(input.value, 'charge');
  assert.equal(micBtn.classList.contains('is-listening'), false);
  assert.equal(micBtn.hidden, true, 'mic button hides when field has text so clear button has that place');
  assert.ok(page.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'charge'), 'results follow spoken words');

  // Clearing the field brings the mic button back
  input.value = '';
  input.fire('input');
  assert.equal(micBtn.hidden, false, 'mic button returns when field is empty again');
});

test('9. Real-service TV: partial voice results are throttled to at most twice a second (500ms) and final lands on first result', async () => {
  const android = makeFakeAndroid({ available: true, withVoice: true });
  const page = await openApp('/?view=tv&chrome=0#/search', { android, storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelector('.search-menu'));
  svc.state.requests.length = 0;

  emitVoice({ state: 'listening' });
  // Fire 5 rapid partials inside 20ms -> at most 1 immediate search right away
  emitVoice({ state: 'heard', text: 'ma', final: false });
  emitVoice({ state: 'heard', text: 'mat', final: false });
  emitVoice({ state: 'heard', text: 'matr', final: false });
  emitVoice({ state: 'heard', text: 'matri', final: false });
  emitVoice({ state: 'heard', text: 'matrix', final: false });

  await waitMs(40);
  const immediateQueries = svc.state.requests.filter((r) => r.path === '/api/search' && r.query.q);
  assert.equal(immediateQueries.length, 1, 'rapid partials do not fire more than once immediately');

  // Final result ("lantern" matches fake-service catalog title "The Lantern Maker") lands on first result once async fetch returns
  emitVoice({ state: 'heard', text: 'lantern', final: true });
  await waitUntil(() => focused(page)?.classList.contains('card'));
  assert.equal(focused(page)?.dataset.id, 'movie-2001', 'async final result lands focus on first result');
});

test('10. CSS rules: opacity-only voice pulse (disabled in light/none/reduced motion), 48px+ phone button, Chromium 56 TV safe', () => {
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');

  assert.match(baseCss, /@keyframes voice-pulse \{[^\n]*opacity: 1[^\n]*opacity: 0\.5/);
  assert.match(baseCss, /\[data-motion="light"\] \.voice-btn\.is-listening \.icon/);
  assert.match(baseCss, /prefers-reduced-motion: reduce[\s\S]*\.voice-btn\.is-listening \.icon \{ animation: none; \}/);

  const tvVoiceBlock = tvCss.match(/\.tv \.query-line[\s\S]*?\.tv \.search-words[^\n]*/)?.[0] ?? '';
  assert.ok(tvVoiceBlock.length > 0);
  assert.doesNotMatch(tvVoiceBlock, /\b(grid|inset|aspect-ratio|clamp\(|gap:)\b|:is\(|:focus-within/, 'TV voice CSS must be Chromium 56 safe');

  const phoneBtn = phoneCss.match(/\.phone \.search-field \.voice-btn \{[^}]+\}/)?.[0] ?? '';
  const w = Number(phoneBtn.match(/width: (\d+)px/)?.[1] ?? 0);
  const h = Number(phoneBtn.match(/height: (\d+)px/)?.[1] ?? 0);
  assert.ok(w >= 48 && h >= 48, `phone mic button must be >= 48px (got ${w}x${h})`);
});
