// End-to-end tests of the real Couch service client against a small local HTTP fake service.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, IMAGES_PREFIX, SOLO_CODE, startFakeService } from './fake-service.mjs';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 30) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 2500) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.tooManyDevices = false;
  svc.state.wrongTries = 0;
  svc.state.retryAfterSeconds = 2;
  svc.state.notReadyProfiles.clear();
  svc.state.isOld = false;
  svc.state.similarPending.clear();
  svc.state.homeBuilder = null;
  svc.state.pickBuilder = null;
  svc.state.requests.length = 0;
  svc.state.lastSettingsPut = null;
  svc.state.resetMutable();
  // Reset mutable profile settings for Nora between tests.
  const nora = svc.profilesByHousehold.maple.find((p) => p.id === 'maple-nora');
  nora.settings = {
    language: 'en',
    trailers: true,
    ask_after: 3,
    audio: ['original'],
    subtitles: ['en', 'nl'],
    subtitles_on: true,
    subtitle_size: 'medium',
    face: { animal: 'fox', colour: 'amber' },
  };
});

async function openApp(path = '/?view=tv', { storedEntries = [], userAgent = '' } = {}) {
  const page = install({ url: `${svc.origin}${path}` });
  if (userAgent) {
    Object.defineProperty(globalThis, 'navigator', { value: { userAgent, language: 'en-US', languages: ['en-US'] }, configurable: true });
  }
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?svc=${run++}`);
  return page;
}

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

// Helpers that stick to fake-dom.mjs's simple selectors.
const focused = (page) => page.screen.querySelector('.is-focus');
const heading = (page) => { let n = focused(page); while (n && !n.classList.contains('row')) n = n.parentNode; return n?.querySelector('h2')?.textContent; };
const dataRows = (page) => page.screen.querySelectorAll('.row').filter((r) => 'row' in r.dataset);
const rowHeadings = (page) => dataRows(page).map((r) => r.querySelector('h2')?.textContent);
const titleCards = (page) => page.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset);
const cardById = (page, id) => titleCards(page).find((c) => c.dataset.id === id);
const rowById = (page, id) => page.screen.querySelectorAll('.row').find((r) => r.dataset.row === id);

test('without a token, the app starts at the code screen with no preview bar and no sample codes', async () => {
  const page = await openApp('/?view=tv');
  assert.ok(page.screen.querySelector('.connect'));
  assert.equal(document.querySelector('#deck'), null, 'no preview bar outside ?demo=1');
  assert.ok(!page.screen.textContent.includes('K7RM'));
  assert.equal(svc.state.requests.length, 0, 'no API calls before connecting');

  // Default view without ?view=: desktop on desktop UA, tv on Tizen UA.
  const desk = await openApp('/', { userAgent: 'Mozilla/5.0 Chrome/131.0' });
  assert.ok(desk.screen.querySelector('.desk'));
  const tizen = await openApp('/', { userAgent: 'Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) Chrome/56.0' });
  assert.ok(tizen.screen.querySelector('.tv'));
});

test('Live TV is hidden when has_live_tv is false on the service', async () => {
  svc.state.hasLiveTv = false;
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 0);
  const railWords = page.screen.querySelectorAll('.rail-word').map((n) => n.textContent);
  assert.ok(!railWords.includes('Live TV'));
});

test('connecting: wrong code, Retry-After in plain words (seconds & minutes) enforced, then right code keeps token and hides locked profiles', async () => {
  const page = await openApp('/?view=desktop');
  const input = page.screen.querySelector('.connect-input');
  const form = page.screen.querySelector('.connect');
  const note = () => page.screen.querySelector('.connect-note').textContent;
  const submit = async (code, expectNote = true) => {
    input.value = code;
    input.fire('input');
    const before = svc.state.requests.length;
    form.fire('submit');
    if (expectNote) await waitUntil(() => svc.state.requests.length > before && note().length > 0);
    else await waitMs(40);
  };

  // First 4 wrong attempts -> 403 wrong_code
  for (let i = 0; i < 4; i++) {
    await submit('ABCD EFGH');
    assert.equal(note(), 'That code isn’t right. Check it and try again.');
  }

  // 5th wrong attempt -> 429 with Retry-After: 90 -> says "Wait 2 minutes." and blocks further requests!
  svc.state.retryAfterSeconds = 90;
  await submit('ABCD EFGH');
  assert.equal(note(), 'Too many tries. Wait 2 minutes.');
  const reqsBefore = svc.state.requests.length;
  await submit(FAMILY_CODE, false);
  assert.equal(svc.state.requests.length, reqsBefore, 'Retry-After is obeyed: no request sent during wait');
  assert.equal(note(), 'Too many tries. Wait 2 minutes.');

  // Short Retry-After in seconds -> counts down in plain words, then accepts right code with spaces & lowercase.
  const page2 = await openApp('/?view=desktop');
  svc.state.wrongTries = 4;
  svc.state.retryAfterSeconds = 1;
  const in2 = page2.screen.querySelector('.connect-input');
  const f2 = page2.screen.querySelector('.connect');
  const note2 = () => page2.screen.querySelector('.connect-note').textContent;
  const send2 = async (code) => {
    in2.value = code;
    in2.fire('input');
    const before = svc.state.requests.length;
    f2.fire('submit');
    await waitUntil(() => svc.state.requests.length > before);
  };
  await send2('ABCD EFGH');
  await waitUntil(() => note2().includes('1 second'));
  assert.equal(note2(), 'Too many tries. Wait 1 second.');
  await waitUntil(() => note2() === '', 2500);

  await send2('m4kp 7w-xr');
  await waitUntil(() => page2.screen.querySelectorAll('.person').length === 2);
  const kept = JSON.parse(page2.stored.get('couch-device'));
  assert.equal(kept.token.length, 64);
  assert.equal(kept.household, 'maple');
  assert.equal(kept.images, IMAGES_PREFIX);
  // Locked profile ("Locked", is_locked: true) is hidden!
  assert.deepEqual(page2.screen.querySelectorAll('.person').map((b) => b.textContent), ['Nora', 'Milo']);

  // Single-person household goes straight to Home.
  const solo = await openApp('/?view=tv');
  const soloInput = solo.screen.querySelector('.tv-field-input');
  soloInput.value = SOLO_CODE.toLowerCase();
  soloInput.fire('input');
  await waitUntil(() => titleCards(solo).length > 0);
  assert.equal(solo.screen.querySelector('.connect'), null);
  assert.equal(solo.screen.querySelector('.opening'), null);

  // 409 too_many_devices shows plain words.
  svc.state.tooManyDevices = true;
  const full = await openApp('/?view=desktop');
  const fin = full.screen.querySelector('.connect-input');
  fin.value = FAMILY_CODE;
  fin.fire('input');
  full.screen.querySelector('.connect').fire('submit');
  await waitUntil(() => full.screen.querySelector('.connect-note').textContent.length > 0);
  assert.equal(full.screen.querySelector('.connect-note').textContent, 'Too many devices are connected to this household.');
});

test('HTTP 401 unknown_device forgets the token and returns to the code screen', async () => {
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 0);

  // Server revokes device token; next call (opening a title) gets 401 -> back to code screen, token forgotten!
  svc.revokeTokens();
  page.press('Enter');
  await waitUntil(() => page.screen.querySelector('.connect'));
  assert.equal(page.stored.get('couch-device'), undefined);
  assert.equal(page.screen.querySelector('.away-bar'), null);
});

test('home rows, lengths, genres, artwork kinds, picture URLs and hidden unavailable features in EN and NL', async () => {
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);

  // Choose Nora (English): opens with 4 lazy rows, stepping down reveals all 10.
  page.press('Enter');
  await waitUntil(() => dataRows(page).length >= 4);
  for (let i = 0; i < 6; i++) page.press('ArrowDown');
  assert.equal(dataRows(page).length, 10);
  assert.deepEqual(rowHeadings(page), [
    'Continue watching',
    'Movies for you',
    'Series for you',
    'All-time greats, for you',
    'We think you’ll like',
    'Because you watched The Lantern Maker',
    'Because you like science fiction',
    'Popular in the Netherlands',
    'Best rated right now',
    'A movie for tonight',
  ]);
  page.press('Escape'); // Back climbs to top row (Continue watching)

  // Fixed menu stands still; Live TV stays hidden when has_live_tv is false.
  const railWords = page.screen.querySelectorAll('.rail-word').map((n) => n.textContent);
  assert.deepEqual(railWords, ['Nora', 'Home', 'Search', 'Pick for me', 'My list', 'History']);
  assert.ok(page.screen.querySelector('.btn-main'), 'Play button is shown now that playing is wired');

  // Verify all 4 art kinds on cards and proper /img/<key>/<size>/<file> URLs!
  const harbour = cardById(page, 'series-2002');
  assert.ok(harbour.querySelector('.composed') && harbour.querySelector('.logo'), 'art.kind logo');
  assert.equal(harbour.querySelector('img.art').dataset.src, `${IMAGES_PREFIX}card/harbourCard.jpg`);
  assert.equal(harbour.querySelector('img.logo').dataset.src, `${IMAGES_PREFIX}logo/harbourLogo.png`);

  const signal = cardById(page, 'movie-2003');
  assert.ok(signal.querySelector('.logo-text'), 'art.kind text with card: null');
  assert.equal(signal.querySelector('img.art').dataset.src, undefined);

  const lantern = cardById(page, 'movie-2001');
  assert.ok(!lantern.querySelector('.composed'), 'art.kind titled has no overlay');
  assert.equal(lantern.querySelector('img.art').dataset.src, `${IMAGES_PREFIX}card/lanternCard.jpg`);

  const salt = cardById(page, 'movie-2004');
  assert.ok(!salt.classList.contains('is-tall'), 'every card is the same wide size');
  assert.ok(salt.querySelector('.is-poster') && salt.querySelector('.composed') && salt.querySelector('.logo-text'), 'poster card uses upper crop, bottom shade, and name in letters');
  assert.equal(salt.textContent, 'Salt and Cedar');
  assert.equal(salt.querySelector('img.art').dataset.src, `${IMAGES_PREFIX}poster-large/saltPoster.jpg`);

  // Stage uses pre-faded hero-tv image and translated length keys ("48m · 6 episodes left")!
  await waitMs(40);
  const stageImg = page.screen.querySelector('.stage-art.is-on');
  assert.equal(stageImg.src, `${IMAGES_PREFIX}hero-tv/harbourHero.jpg`);
  assert.ok(page.screen.querySelector('.picture').classList.contains('is-pre-faded'));
  assert.match(page.screen.querySelector('.stage-info').textContent, /48m · 6 episodes left/);

  // Switch to Milo (Dutch, no Continue watching -> featured set + non-personalised rows!)
  page.press('Escape');
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('ArrowRight', 'Enter');
  await waitUntil(() => dataRows(page).length >= 4 && page.screen.getAttribute('lang') === 'nl');
  assert.deepEqual(rowHeadings(page), [
    'Populaire films',
    'Populaire series',
    'De allerbeste',
    'Best beoordeeld: Misdaad',
  ]);
  assert.equal(page.screen.getAttribute('lang'), 'nl');
  assert.equal(focused(page).textContent, 'Afspelen', 'featured uses Play now that playing is active');
});

test('title page: details, cast, season switching, null still, and 3s poll for is_similar_ready without moving focus', async () => {
  svc.state.similarPending.set('series-2002', 1); // first /api/title returns is_similar_ready: false
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 0);

  // Open Harbour of Glass directly via Movies/Series row (row 2 = Series for you -> card 2 = Harbour of Glass, or navigate down to title page).
  // Navigate directly to title page to test title details, seasons, and similar polling.
  const pageTitle = await openApp('/?view=tv&profile=maple-nora#/title/series-2002', { storedEntries: [...page.stored.entries()] });
  await waitUntil(() => pageTitle.screen.querySelector('.quiet')?.textContent.includes('Lotte Bakker'));
  assert.match(pageTitle.screen.querySelector('.quiet').textContent, /2022 · Drama, Crime · Lotte Bakker, Daan Visser/);
  assert.ok(pageTitle.screen.querySelector('.btn-main'), 'Play shown');
  assert.ok(pageTitle.screen.textContent.includes('Remove from Continue Watching'), 'Remove shown');
  assert.ok(pageTitle.screen.querySelector('.row-empty'), 'calm empty cards while similar is still loading');

  // Switch from Season 1 to Season 2 -> fetches season=2 and shows Winter Pier!
  // On series-2002 the named Play button wraps "Watched" onto a second button line, so Down walks through both lines.
  pageTitle.press('ArrowDown');
  if (focused(pageTitle).textContent === 'Watched') pageTitle.press('ArrowDown');
  pageTitle.press('ArrowRight');
  await waitUntil(() => pageTitle.screen.textContent.includes('1. Winter Pier'));
  assert.ok(pageTitle.screen.textContent.includes('2. Dry Dock'));
  assert.equal(focused(pageTitle).textContent, 'Season 2', 'focus stays on Season 2 pill');

  // Wait for 3s is_similar_ready poll -> Similar row fills in without moving focus off Season 2!
  await waitUntil(() => (rowById(pageTitle, 'more')?.querySelectorAll('.card').length ?? 0) === 4, 4500);
  assert.equal(focused(pageTitle).textContent, 'Season 2', 'similar poll never moves focus');

  // Desktop title page shows Play, Save, Download and Trailer, shows at most 3 genres, and uses hero-desktop.
  const desk = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => desk.screen.querySelectorAll('.person').length === 2);
  desk.screen.querySelector('.person').click();
  await waitUntil(() => titleCards(desk).length > 0);
  // Click The Lantern Maker in Movies for you (has 5 genres in catalog -> must show at most 3!)
  rowById(desk, 'movies').querySelectorAll('.card')[0].click();
  await waitUntil(() => desk.screen.querySelector('.quiet')?.textContent.includes('Bram Vermeer'));
  assert.ok(desk.screen.querySelector('.btn-main'), 'Play shown');
  assert.equal(desk.screen.querySelector('.btn-download')?.textContent, 'Download', 'Download shown on desktop');
  assert.ok(desk.screen.querySelector('.btn-trailer'), 'Trailer button still works');
  assert.match(desk.screen.querySelector('.quiet').textContent, /^2021 · Adventure, Fantasy, Sci-fi · /, 'at most 3 genres shown');
  assert.equal(desk.screen.querySelector('.stage-art.is-on').src, `${IMAGES_PREFIX}hero-desktop/lanternHero.jpg`);

  // Phone title page uses hero-phone, shows Play, Save and Download; TV never shows Download.
  const phone = await openApp('/?view=phone', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelectorAll('.person').length === 2);
  phone.screen.querySelector('.person').click();
  await waitUntil(() => titleCards(phone).length > 0);
  cardById(phone, 'movie-2001').click();
  await waitUntil(() => phone.screen.querySelector('.quiet')?.textContent.includes('Bram Vermeer'));
  assert.equal(phone.screen.querySelector('.stage-art.is-on').src, `${IMAGES_PREFIX}hero-phone/lanternHero.jpg`);
  assert.ok(phone.screen.querySelector('.btn-main'));
  assert.equal(phone.screen.querySelector('.btn-download')?.textContent, 'Download', 'Download shown on phone');
  assert.equal(pageTitle.screen.querySelector('.btn-download'), null, 'Download never shown on TV');
});

test('search, saved and pick work against the real service', async () => {
  // Desktop Search: browse, query, empty result, genre
  const page = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.screen.querySelector('.person').click();
  await waitUntil(() => titleCards(page).length > 0);

  page.screen.querySelector('.rail-search').click();
  const input = page.screen.querySelector('.search-input');
  assert.equal(input.getAttribute('placeholder'), 'Movies and series', 'no mention of channels when Live TV hidden');
  await waitUntil(() => page.screen.querySelectorAll('.genre').length === 4);
  assert.deepEqual(page.screen.querySelectorAll('.genre-name').map((n) => n.textContent), ['Science fiction', 'Crime', 'Western', 'TV movie']);

  const wallCards = () => page.screen.querySelector('.wall')?.querySelectorAll('.card').filter((c) => 'id' in c.dataset) ?? [];
  input.value = 'lantern';
  input.fire('input');
  await waitUntil(() => wallCards().some((c) => c.dataset.id === 'movie-2001'));

  input.value = 'zzzz';
  input.fire('input');
  await waitUntil(() => page.screen.textContent.includes('Nothing found for “zzzz”'));

  input.value = '';
  input.fire('input');
  await waitUntil(() => page.screen.querySelectorAll('.genre').length === 4);
  page.screen.querySelectorAll('.genre')[1].click(); // Crime
  await waitUntil(() => wallCards().some((c) => c.dataset.id === 'series-2002'));

  // Saved: Nora has saved + because_you_saved; Milo has calm empty message without mentioning Save
  page.screen.querySelector('.rail-saved').click();
  await waitUntil(() => page.screen.textContent.includes('Because you saved The Lantern Maker'));
  assert.equal(wallCards().length, 2);

  // Pick: renders picks and uses hero-pick
  page.screen.querySelector('.rail-pick').click();
  await waitUntil(() => page.screen.querySelector('.stage-art.is-on'));
  assert.equal(page.screen.querySelector('.stage-art.is-on').src, `${IMAGES_PREFIX}hero-pick/lanternHero.jpg`);
  const firstPick = page.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  page.press('ArrowRight');
  const secondPick = page.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  assert.notEqual(secondPick, firstPick);

  // About page has real text and no "Show preview bar"
  page.screen.querySelector('.rail-me').click();
  assert.ok(!page.screen.textContent.includes('Show preview bar'));
  page.screen.querySelectorAll('.btn').find((b) => b.textContent === 'About').click();
  assert.ok(!page.screen.textContent.includes('design preview'));
  assert.ok(!page.screen.textContent.includes('Show preview bar'));

  // Milo's empty Saved (Save is enabled, so explains how to save)
  const milo = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => milo.screen.querySelectorAll('.person').length === 2);
  milo.press('ArrowRight', 'Enter');
  await waitUntil(() => titleCards(milo).length > 0);
  milo.press('ArrowLeft', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter'); // My list
  await waitUntil(() => milo.screen.querySelector('.empty'));
  assert.match(milo.screen.querySelector('.empty').textContent, /Hier staat nog niets/);
});

test('settings: loads /api/languages (with english_name fallback) and PUTs exact snake_case payload', async () => {
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => titleCards(page).length > 0);

  // Open Nora's settings (Left -> rail on Home; Up -> Nora, right above it; Enter)
  page.press('ArrowLeft', 'ArrowUp', 'Enter');
  await waitUntil(() => page.screen.querySelector('.me'));

  // Open Audio list -> Add a language -> names are in the app's own language (German, Icelandic, not Deutsch)!
  page.screen.querySelectorAll('.setting')[3].click();
  page.screen.querySelector('.ask').querySelectorAll('button').find((b) => b.textContent === 'Add a language').click();
  const langNames = page.screen.querySelector('.ask').querySelectorAll('button').map((b) => b.textContent);
  assert.ok(langNames.includes('Icelandic'), `expected Icelandic in ${langNames}`);
  assert.ok(langNames.includes('German'), `expected German in ${langNames}`);
  page.screen.querySelector('.ask').querySelectorAll('button').find((b) => b.textContent === 'German').click();
  await waitUntil(() => svc.state.lastSettingsPut?.audio?.includes('de'));

  assert.deepEqual(svc.state.lastSettingsPut, {
    language: 'en',
    trailers: true,
    ask_after: 3,
    audio: ['original', 'de'],
    subtitles: ['en', 'nl'],
    subtitles_on: true,
    subtitle_size: 'medium',
    face: { animal: 'fox', colour: 'amber' },
  });

  // Switch language to Dutch -> UI updates once lang/nl.json loads, says "Engels" (not "English") and PUTs language: "nl"
  page.press('Escape');
  page.screen.querySelectorAll('.setting')[0].click();
  page.screen.querySelector('.ask').querySelectorAll('button').find((b) => b.textContent === 'Nederlands').click();
  await waitUntil(() => svc.state.lastSettingsPut?.language === 'nl' && page.screen.getAttribute('lang') === 'nl');
  assert.equal(page.screen.getAttribute('lang'), 'nl');
  assert.equal(page.screen.querySelectorAll('.setting')[0].textContent, 'TaalNederlands');
  assert.equal(page.screen.querySelectorAll('.setting')[4].textContent, 'OndertitelingEngels, Nederlands');
});

test('waiting: last known page shows at once from localStorage and renews in background without moving focus', async () => {
  // First visit caches profiles and Home in localStorage.
  const first = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => first.screen.querySelectorAll('.person').length === 2);
  first.press('Enter');
  await waitUntil(() => dataRows(first).length >= 4);
  const carried = [...first.stored.entries()];

  // Next reload: pause /api/home, drop `continue` and move `movie-2004` from col 1 to col 4 in `movies`!
  let releaseHome;
  const homeGate = new Promise((r) => { releaseHome = r; });
  svc.state.homeBuilder = (profileId, payload) => {
    const movies = payload.rows.find((r) => r.id === 'movies');
    movies.titles = ['movie-2007', 'movie-2008', 'movie-2009', 'movie-2001', 'movie-2004', 'movie-2010'];
    payload.rows = payload.rows.filter((r) => r.id !== 'continue');
    return payload;
  };
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (input, init) => {
    if (String(input).includes('/api/home')) await homeGate;
    return realFetch(input, init);
  };
  try {
    const second = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: carried });
    // Cached Home is rendered IMMEDIATELY before /api/home finishes (4 lazy rows)!
    assert.equal(dataRows(second).length, 4);
    // User navigates to Movies for you -> Salt and Cedar (movie-2004)
    second.press('ArrowDown', 'ArrowRight');
    assert.equal(heading(second), 'Movies for you');
    assert.equal(focused(second).dataset.id, 'movie-2004');

    // Now background /api/home resolves with shifted rows and shifted card index!
    releaseHome();
    await waitUntil(() => !rowById(second, 'continue'));
    // Focus MUST still be on Salt and Cedar (movie-2004) inside Movies for you!
    assert.equal(heading(second), 'Movies for you');
    assert.equal(focused(second).dataset.id, 'movie-2004');
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('waiting: a new person (503 not_ready) sees calm empty cards and retries every 10 seconds until ready', async (t) => {
  svc.state.notReadyProfiles.add('maple-milo');
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  // Pick Milo
  page.press('ArrowRight', 'Enter');
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/home' && r.query.profile === 'maple-milo'));
  await waitMs(40);
  // Calm empty cards, NO error banner!
  assert.ok(page.screen.querySelectorAll('.card-empty').length >= 10);
  assert.equal(page.screen.querySelector('.away-bar'), null, '503 not_ready is not an error');

  // Rail still opens and closes cleanly while empty cards are shown!
  page.press('ArrowLeft');
  assert.ok(page.screen.querySelector('.rail').classList.contains('is-open'));
  page.press('ArrowRight');
  assert.ok(!page.screen.querySelector('.rail').classList.contains('is-open'));

  // Test 10s retry with mock timers: Milo is now first on Who's watching ("Verder als Milo") and becomes ready on retry!
  const carried = [...page.stored.entries()];
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const page2 = await openApp('/?view=tv', { storedEntries: carried });
  assert.equal(focused(page2).textContent, 'Verder als Milo');
  page2.press('Enter');
  await waitMs(40);
  assert.ok(page2.screen.querySelectorAll('.card-empty').length >= 10);

  svc.state.notReadyProfiles.delete('maple-milo');
  t.mock.timers.tick(10000);
  await waitUntil(() => titleCards(page2).length > 0);
  assert.equal(page2.screen.querySelectorAll('.card-empty').length, 0);
  assert.equal(dataRows(page2)[0].querySelector('h2').textContent, 'Populaire films');
});

test('waiting: when the service is away, keep showing what there is with one short line', async () => {
  const first = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => first.screen.querySelectorAll('.person').length === 2);
  first.press('Enter');
  await waitUntil(() => dataRows(first).length >= 4);
  const carried = [...first.stored.entries()];

  // Take service offline (500 internal)
  svc.state.away = true;
  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: carried });
  await waitUntil(() => page.screen.querySelector('.away-bar'));
  // Cached content stays completely visible alongside one short line!
  assert.equal(dataRows(page).length, 4);
  assert.equal(page.screen.querySelector('.away-bar').textContent, 'Can’t reach Couch right now.');

  // Service returns -> next call clears the short line!
  svc.state.away = false;
  page.press('ArrowLeft', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter'); // My list
  await waitUntil(() => !page.screen.querySelector('.away-bar'));
  assert.equal(page.screen.querySelector('.away-bar'), null);

  // TCP network drop (fetch rejects) also keeps cached content and shows the one short line!
  svc.state.awayNetworkDrop = true;
  const dropped = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: carried });
  await waitUntil(() => dropped.screen.querySelector('.away-bar'));
  assert.equal(dataRows(dropped).length, 4);
  assert.equal(dropped.screen.querySelector('.away-bar').textContent, 'Can’t reach Couch right now.');
});

test('TV speed: pictures only for cards on and next to the screen, lazy rows on Down, and zero storage/JSON work during button presses', async () => {
  const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
  page.press('Enter');
  await waitUntil(() => dataRows(page).length >= 4);

  const initialRows = dataRows(page);
  assert.equal(initialRows.length, 4, 'opens with focus row + 3 below');
  const loadedIn = (rowEl) => rowEl.querySelectorAll('img.art').filter((img) => img.hasAttribute('src')).length;

  // Focused on row 0 (Continue watching), row 1 (Movies for you, 12 cards) is right below.
  // Rows 2..3 MUST have ZERO loaded pictures! And row 1 loads only on/next to screen, not all 12!
  assert.ok(loadedIn(initialRows[0]) >= 1);
  assert.ok(loadedIn(initialRows[1]) > 0 && loadedIn(initialRows[1]) <= 6, `row 1 loaded ${loadedIn(initialRows[1])} of 12 cards`);
  for (let r = 2; r < initialRows.length; r++) {
    assert.equal(loadedIn(initialRows[r]), 0, `off-screen row ${r} must not load pictures`);
  }

  // Instrument JSON.parse, localStorage.getItem and createElement during rapid TV arrow presses!
  const origParse = JSON.parse;
  const origGet = localStorage.getItem;
  const origCreate = document.createElement;
  let parses = 0;
  let reads = 0;
  let createdRowsRight = 0;
  JSON.parse = (...a) => { parses += 1; return origParse(...a); };
  localStorage.getItem = (...a) => { reads += 1; return origGet(...a); };
  document.createElement = (tag, ...a) => {
    if (tag === 'section') createdRowsRight += 1;
    return origCreate(tag, ...a);
  };
  try {
    page.press('ArrowRight', 'ArrowRight', 'ArrowLeft');
    assert.equal(createdRowsRight, 0, 'zero new rows built during horizontal presses');
    page.press('ArrowDown', 'ArrowRight', 'ArrowRight', 'ArrowRight', 'ArrowDown', 'ArrowDown', 'ArrowDown');
  } finally {
    JSON.parse = origParse;
    localStorage.getItem = origGet;
    document.createElement = origCreate;
  }

  assert.equal(parses, 0, 'zero JSON.parse during TV button presses');
  assert.equal(reads, 0, 'zero localStorage reads during TV button presses');

  // After moving down to row 4: rows 0..7 are drawn (3 below focus), rows 3..5 loaded, row 0 & 1 unloaded, row 7 still unloaded!
  const rows = dataRows(page);
  assert.equal(rows.length, 8, 'row 4 + 3 ahead = 8 drawn rows');
  assert.equal(loadedIn(rows[0]), 0, 'row 0 unloaded after scrolling away');
  assert.equal(loadedIn(rows[1]), 0, 'row 1 unloaded after scrolling away');
  assert.ok(loadedIn(rows[4]) > 0 && loadedIn(rows[4]) <= 6);
  assert.equal(loadedIn(rows[7]), 0, 'far row 7 still unloaded');
});

test('TV search, Pick renewal without swapping title, and Desktop background renewal preserve focus', async () => {
  // TV search against real service: popular + genres -> type query -> results -> clear -> open genre
  const tv = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tv.screen.querySelectorAll('.person').length === 2);
  tv.press('Enter');
  await waitUntil(() => dataRows(tv).length >= 4);
  tv.press('ArrowLeft', 'ArrowDown', 'Enter'); // Search
  await waitUntil(() => tv.screen.querySelectorAll('.search-word').length === 4);
  const searchCards = () => tv.screen.querySelector('.search-window').querySelectorAll('.card').filter((c) => 'id' in c.dataset);
  const searchInput = tv.screen.querySelector('.tv-field-input');
  searchInput.value = 'lantern';
  searchInput.fire('input');
  await waitUntil(() => searchCards().some((c) => c.dataset.id === 'movie-2001'));
  assert.equal(focused(tv), tv.screen.querySelector('.tv-field'), 'field keeps focus while typing');
  tv.press('ArrowRight');
  assert.equal(focused(tv).dataset.id, 'movie-2001');

  // Pick background renewal keeps the currently shown title on screen!
  const carried = [...tv.stored.entries()];
  const firstPickPage = await openApp('/?view=tv&profile=maple-nora#/pick', { storedEntries: carried });
  await waitUntil(() => firstPickPage.screen.querySelector('.stage-info')?.querySelector('img'));
  const pickCarried = [...firstPickPage.stored.entries()];
  const shownBefore = firstPickPage.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  // Server changes the pick order in background
  svc.state.pickBuilder = () => ['movie-2007', 'movie-2008', 'movie-2009'];
  const secondPickPage = await openApp('/?view=tv&profile=maple-nora#/pick', { storedEntries: pickCarried });
  const shownImmediate = secondPickPage.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  await waitMs(80);
  const shownAfterRenew = secondPickPage.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  assert.equal(shownAfterRenew, shownImmediate, 'background renewal does not swap the pick out from under the user');
  assert.ok(shownBefore);

  // Desktop background renewal keeps focus on the same card when rows update!
  let releaseDesk;
  const deskGate = new Promise((r) => { releaseDesk = r; });
  svc.state.homeBuilder = (profileId, payload) => {
    const movies = payload.rows.find((r) => r.id === 'movies');
    movies.titles = ['movie-2009', 'movie-2008', 'movie-2001', 'movie-2004'];
    return payload;
  };
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (input, init) => {
    if (String(input).includes('/api/home')) await deskGate;
    return realFetch(input, init);
  };
  try {
    const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: carried });
    const saltCard = cardById(desk, 'movie-2004');
    saltCard.focus();
    assert.equal(document.activeElement.dataset.id, 'movie-2004');
    releaseDesk();
    await waitUntil(() => rowById(desk, 'movies').querySelectorAll('.card')[0].dataset.id === 'movie-2009');
    assert.equal(document.activeElement.dataset.id, 'movie-2004', 'desktop keeps focus on the same title');
  } finally {
    globalThis.fetch = realFetch;
  }

  // Phone tabs hide Live TV in real mode too
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: carried });
  assert.deepEqual(phone.screen.querySelectorAll('.tab').map((b) => b.textContent), ['Home', 'Search', 'My list', 'Nora']);

  // All 7 service length keys translate cleanly in both EN and NL.
  const { costLine } = await import('../site/js/library.js');
  const { readFileSync } = await import('node:fs');
  const { registerLanguage, speak } = await import('../site/js/language.js');
  registerLanguage('nl', JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8')));
  const allLengthTitle = {
    kind: 'series',
    length: [
      { key: 'duration', minutes: 142 },
      { key: 'time_left', minutes: 42 },
      { key: 'per_episode', minutes: 55 },
      { key: 'seasons', count: 3 },
      { key: 'episodes', count: 8 },
      { key: 'episodes_left', count: 5 },
      { key: 'last_episode' },
    ],
  };
  speak('en');
  assert.deepEqual(costLine(allLengthTitle), ['2h 22m', '42 min left', '55m an episode', '3 seasons', '8 episodes', '5 episodes left', 'last episode of the season']);
  speak('nl');
  assert.deepEqual(costLine(allLengthTitle), ['2u 22m', 'nog 42 min', '55 min per aflevering', '3 seizoenen', '8 afleveringen', 'nog 5 afleveringen', 'laatste aflevering van het seizoen']);
  speak('en');

  // TV code field also obeys Retry-After, clears boxes on wrong code, and blocks retries during cooldown.
  svc.state.wrongTries = 4;
  svc.state.retryAfterSeconds = 45;
  const tvPad = await openApp('/?view=tv');
  const codeInput = tvPad.screen.querySelector('.tv-field-input');
  codeInput.value = 'abcdefgh';
  codeInput.fire('input');
  await waitUntil(() => tvPad.screen.querySelector('.connect-note').textContent.includes('45'));
  assert.equal(tvPad.screen.querySelector('.connect-note').textContent, 'Too many tries. Wait 45 seconds.');
  assert.equal(tvPad.screen.querySelectorAll('.connect-box').map((b) => b.textContent).join(''), '', 'boxes cleared on wrong code');
  const tries = () => svc.state.requests.filter((r) => r.path === '/api/connect').length;
  const before = tries();
  assert.ok(before > 0);
  codeInput.value = 'abcdefgh';
  codeInput.fire('input');
  await waitMs(40);
  assert.equal(tries(), before, 'TV code field blocks retry during Retry-After');
});
