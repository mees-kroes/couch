// End-to-end tests:
// 1. "Not for me" (/api/dislike + /api/health can:['dislike'] + Title/Pick/Menu/History/Search/Undo/Rollback/Demo)
// 2. Disconnected device (401 + normal disconnect) forgets its logbook before sending with a new token
// 3. Live TV on TV top fade over 52 px (fixed layer, no filter/mask/inset, Chromium 56 CSS rules)
// 4. Fetching waiting screen across TV, desktop and phone (0.095 -> 10% monotonic, null -> no percent, moods, "Stop waiting" only button)
// 5. Chromecast TV walk (?view=tv&chrome=0) with ONLY arrows, OK, Back (+ Home) & CouchAndroid.about() update line.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { diary } from '../site/js/diary.js';
import { setLevel } from '../site/js/motion.js';
import { store } from '../site/js/store.js';
import { ANNOYED_MS, FAINTED_MS } from '../site/js/waiting.js';
import { clearWatchedUndo } from '../site/js/watched.js';
import { clearSeenWhy, markSeenWhy } from '../site/js/why.js';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, IMAGES_PREFIX, SOLO_CODE, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3500, info = null) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for condition${info ? `: ${info()}` : ''}`);
}

async function drainMicrotasks(rounds = 30) {
  for (let i = 0; i < rounds; i++) await new Promise((r) => setImmediate(r));
}

function createFakePlayer({ platform = 'android', canPlayLive = true } = {}) {
  const handlers = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0, paused: false };
  return {
    platform,
    canPlayLive: () => canPlayLive,
    calls,
    state,
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    load(src) { calls.push({ method: 'load', src }); state.state = 'loading'; state.currentTime = src.startTime || 0; state.paused = false; },
    play() { calls.push({ method: 'play' }); state.paused = false; state.state = 'playing'; },
    pause() { calls.push({ method: 'pause' }); state.paused = true; state.state = 'paused'; },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
    seek(s) { calls.push({ method: 'seek', s }); state.currentTime = s; },
    setAudioTrack() {},
    setSubtitleTrack() {},
    setVolume() {},
    setMuted() {},
    exit() { calls.push({ method: 'exit' }); },
    getState() { return { ...state }; },
    on(event, fn) {
      if (!handlers.has(event)) handlers.set(event, new Set());
      handlers.get(event).add(fn);
      return () => handlers.get(event)?.delete(fn);
    },
    emit(event, payload) {
      if (event === 'state' && payload?.state) state.state = payload.state;
      if (event === 'time') {
        if (Number.isFinite(payload?.currentTime)) state.currentTime = payload.currentTime;
        if (Number.isFinite(payload?.duration)) state.duration = payload.duration;
      }
      for (const fn of [...(handlers.get(event) ?? [])]) fn(payload);
    },
  };
}

let svc;
let seq = 0;

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return {
    token,
    entries: [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]],
  };
}

async function openApp(path, { storedEntries = [], couchPlayer = undefined, couchAndroid = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  globalThis.CouchAndroid = couchAndroid;
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?p19=${seq++}`);
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');
const askButtons = (page) => page.screen.querySelector('.ask-buttons')?.querySelectorAll('button').map((b) => b.textContent) ?? [];
const rowById = (page, id) => page.screen.querySelectorAll('.row').find((r) => r.dataset.row === id);

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.notReadyProfiles.clear();
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  clearWatchedUndo();
  clearSeenWhy();
  setLevel(null);
  globalThis.CouchAndroid = undefined;
});

// ---------------------------------------------------------------------------
// 1. "NOT FOR ME" (Dutch "Niets voor mij")
// ---------------------------------------------------------------------------

test('1a. Not for me: hidden completely when /api/health has no "dislike" in can; shown in exact order & menu position when advertised', async () => {
  // Older service: /api/health without "dislike" -> zero buttons, zero menu lines, nothing.
  svc.state.can = ['watched', 'history', 'shown'];
  const { entries: oldEntries } = deviceEntries('maple');
  const oldTitle = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: oldEntries });
  await waitUntil(() => oldTitle.screen.querySelector('.btn-watched') && svc.state.requests.some((r) => r.path === '/api/health'));
  assert.equal(oldTitle.screen.querySelector('.btn-dislike'), null, 'no Not for me button when service does not advertise dislike');

  const oldPick = await openApp('/?view=desktop&profile=maple-nora#/pick', { storedEntries: [...oldTitle.stored.entries()] });
  await waitUntil(() => oldPick.screen.querySelector('.pick-other'));
  assert.equal(oldPick.screen.querySelector('.pick-dislike'), null, 'no Not for me button on Pick when not advertised');

  const oldHome = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: [...oldTitle.stored.entries()] });
  await waitUntil(() => oldHome.screen.querySelectorAll('.card-box').length >= 10);
  oldHome.screen.querySelector('.card-dots').click();
  assert.ok(!askButtons(oldHome).includes('Not for me'), 'no menu line when not advertised');
  oldHome.press('Escape');

  // Service with "dislike" in /api/health can: exact title button order on desktop, phone and TV!
  svc.state.can = ['watched', 'history', 'shown', 'dislike'];
  const { entries } = deviceEntries('maple');
  const deskTitle = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: entries });
  await waitUntil(() => deskTitle.screen.querySelector('.btn-dislike'));
  const deskLabels = deskTitle.screen.querySelector('.stage-actions').querySelectorAll('button').map((b) => b.textContent);
  assert.deepEqual(deskLabels, ['Play', 'Saved', 'Not for me', 'Watched', 'Download', 'Trailer'], 'desktop button order');
  assert.ok(deskTitle.screen.querySelector('.btn-dislike').querySelector('.icon'), 'has outline thumb-down icon');

  // Clicking on title page fills ONLY the button without jumping/re-rendering the page!
  const beforeBtn = deskTitle.screen.querySelector('.btn-dislike');
  beforeBtn.click();
  assert.equal(deskTitle.screen.querySelector('.btn-dislike'), beforeBtn, 'title page does not jump or rebuild DOM');
  assert.ok(beforeBtn.classList.contains('is-disliked-on'), 'filled white immediately');
  assert.equal(beforeBtn.getAttribute('aria-pressed'), 'true');
  await waitUntil(() => svc.state.dislikePuts.length === 1);
  assert.deepEqual(svc.state.dislikePuts[0], { profile: 'maple-nora', id: 'movie-2001', on: true });

  // Clicking again turns it off!
  beforeBtn.click();
  assert.equal(beforeBtn.classList.contains('is-disliked-on'), false);
  await waitUntil(() => svc.state.dislikePuts.length === 2);
  assert.deepEqual(svc.state.dislikePuts[1], { profile: 'maple-nora', id: 'movie-2001', on: false });

  // Phone title page order: Play above, then Save, Not for me, Watched, Download, Trailer.
  const phoneTitle = await openApp('/?view=phone&profile=maple-nora#/title/movie-2001', { storedEntries: [...deskTitle.stored.entries()] });
  await waitUntil(() => phoneTitle.screen.querySelector('.btn-dislike'));
  assert.equal(phoneTitle.screen.querySelector('.btn-main').textContent, 'Play');
  assert.deepEqual(
    phoneTitle.screen.querySelector('.title-buttons').querySelectorAll('button').map((b) => b.textContent),
    ['Saved', 'Not for me', 'Watched', 'Download', 'Trailer'],
  );

  // TV title page order: Play, Save, Not for me, Watched; wrapped 2nd line reachable with TV arrows!
  const tvSeries = await openApp('/?view=tv&profile=maple-nora#/title/series-2002', { storedEntries: [...deskTitle.stored.entries()] });
  await waitUntil(() => tvSeries.screen.querySelector('.btn-dislike'));
  assert.deepEqual(
    tvSeries.screen.querySelector('.stage-actions').querySelectorAll('button').map((b) => b.textContent.replace(/Low Tide$/, '')),
    ['Continue S1 E2', 'Save', 'Not for me', 'Watched'],
  );
  // The named Play button wraps "Watched" onto line 2 -> Down goes to Watched, Up goes back to line 1!
  assert.ok(tvSeries.screen.querySelector('.tv').classList.contains('has-two-action-lines'));
  tvSeries.press('ArrowDown');
  assert.equal(focused(tvSeries).textContent, 'Watched', 'Down walks into 2nd line of wrapped TV buttons');
  tvSeries.press('ArrowUp');
  assert.match(focused(tvSeries).textContent, /^Continue S1 E2/, 'Up returns to 1st line');

  // Context menu position: last line before "Why is this here?"!
  markSeenWhy();
  const deskHome = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: [...deskTitle.stored.entries()] });
  await waitUntil(() => deskHome.screen.querySelectorAll('.card-box').length >= 10);
  deskHome.screen.querySelector('.card-dots').click();
  const items = askButtons(deskHome);
  assert.equal(items[items.length - 1], 'Why is this here?');
  assert.equal(items[items.length - 2], 'Not for me', 'Not for me is last line before Why is this here?');
});

test('1b. Not for me on rows: leaves every row without jumping, neighbour gets focus, empty row disappears, Undo notice restores, slow GET cannot bring it back, refusal rolls back with notice', async () => {
  const { entries } = deviceEntries('maple');
  // Custom home with a 1-card row ("tonight") AND a multi-card row ("for_you") sharing movie-2001, in Dutch (maple-milo)!
  svc.state.homeBuilder = (profileId, payload, buildTitles) => ({
    ...payload,
    language: 'nl',
    rows: [
      { id: 'for_you', name: { key: 'for_you' }, titles: ['movie-2001', 'movie-2004', 'movie-2007'] },
      { id: 'tonight', name: { key: 'movie_tonight' }, titles: ['movie-2001'] },
      { id: 'series', name: { key: 'series_to_start' }, titles: ['series-2005'] },
    ],
    titles: buildTitles(['movie-2001', 'movie-2004', 'movie-2007', 'series-2005'], 'nl', false),
  });

  // TV in Dutch: hold OK on movie-2001 in for_you -> choose "Niets voor mij".
  const tv = await openApp('/?view=tv&profile=maple-milo#/home', { storedEntries: entries });
  await waitUntil(
    () => rowById(tv, 'for_you') && tv.screen.getAttribute('lang') === 'nl' && svc.state.requests.some((r) => r.path === '/api/health'),
    3500,
    () => `rows=${tv.screen.querySelectorAll('.row').map((r) => r.dataset.row)} lang=${tv.screen.getAttribute('lang')} health=${svc.state.requests.some((r) => r.path === '/api/health')}`,
  );
  assert.ok(rowById(tv, 'tonight'), 'single-card row starts present');

  // Move from featured Play button down onto movie-2001 card in for_you, then open context menu via Menu key!
  tv.press('ArrowDown');
  assert.equal(focused(tv).dataset.id, 'movie-2001');
  tv.window.fire('keydown', { key: 'ContextMenu', target: focused(tv) });
  await waitUntil(() => tv.screen.querySelector('.ask-buttons'));
  const notForMe = tv.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Niets voor mij');
  assert.ok(notForMe, 'Dutch label is "Niets voor mij"');
  svc.state.homeDelayMs = 80; // simulate slow GET /api/home while PUT is in flight!
  notForMe.click();

  // Immediately: movie-2001 gone from EVERY row, single-card row "tonight" vanished, focus moved to neighbour movie-2004,
  // and bottom .notice says "Niets voor mij" with "Ongedaan maken"!
  assert.equal(rowById(tv, 'tonight'), undefined, 'empty row disappears immediately');
  assert.deepEqual(rowById(tv, 'for_you').querySelectorAll('.card').map((c) => c.dataset.id), ['movie-2004', 'movie-2007']);
  assert.equal(focused(tv).dataset.id, 'movie-2004', 'focus moves straight to neighbour');
  const notice = tv.screen.querySelector('.notice');
  assert.ok(notice, 'existing .notice shown');
  assert.equal(notice.querySelector('.notice-text').textContent, 'Niets voor mij');
  assert.equal(notice.querySelector('.notice-action').textContent, 'Ongedaan maken');

  await waitMs(130); // wait past slow GET /api/home -> movie-2001 MUST NOT come back!
  assert.deepEqual(rowById(tv, 'for_you').querySelectorAll('.card').map((c) => c.dataset.id), ['movie-2004', 'movie-2007'], 'slow GET never brings disliked card back');

  // Press "Ongedaan maken" in the notice -> card AND its empty row come right back!
  svc.state.homeDelayMs = 0;
  notice.querySelector('.notice-action').click();
  await waitUntil(() => svc.state.dislikePuts.length === 2);
  assert.equal(svc.state.dislikePuts[1].on, false);
  assert.ok(rowById(tv, 'for_you').querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'), 'Undo restores card to row');
  assert.ok(rowById(tv, 'tonight'), 'Undo restores row that had disappeared');

  // Refusal: service says 500 -> card rolls back AND short notice appears!
  svc.state.refuseDislike = true;
  tv.window.fire('keydown', { key: 'ContextMenu', target: focused(tv) });
  await waitUntil(() => tv.screen.querySelector('.ask-buttons'));
  tv.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Niets voor mij').click();
  await waitUntil(() => tv.screen.querySelector('.notice')?.textContent === 'Couch is nu niet bereikbaar.');
  assert.ok(rowById(tv, 'for_you').querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'), 'refusal rolls card back');
});

test('1c. Not for me on Pick for me (TV/Desktop/Phone), Search (still found without mark), History (thumb-down + 1 press off), Playing (asks nothing & next answer clears), per-profile & ?demo=1', async () => {
  const { entries } = deviceEntries('maple');

  // Pick for me across TV, Desktop, Phone: beside "Another one", pressing advances at once + Undo restores!
  for (const view of ['tv', 'desktop', 'phone']) {
    svc.state.resetMutable();
    const page = await openApp(`/?view=${view}&profile=maple-nora#/pick`, { storedEntries: deviceEntries('maple').entries });
    await waitUntil(() => page.screen.querySelector('.pick-dislike'));
    const currentName = () => page.screen.querySelector('.logo')?.getAttribute('alt') ?? page.screen.querySelector('.logo-text')?.textContent;
    const first = currentName();
    if (view === 'tv') {
      page.press('ArrowDown');
      assert.equal(focused(page).textContent, 'Not for me', 'TV Pick: ArrowDown reaches Not for me');
      page.press('Enter');
    } else {
      page.screen.querySelector('.pick-dislike').click();
    }
    assert.notEqual(currentName(), first, `${view} Pick: goes to next title at once`);
    assert.equal(page.screen.querySelector('.notice')?.querySelector('.notice-text')?.textContent, 'Not for me');
    // Undo brings first pick right back!
    page.screen.querySelector('.notice').querySelector('.notice-action').click();
    assert.equal(currentName(), first, `${view} Pick: Undo restores previous pick`);
    await waitUntil(() => svc.state.dislikePuts.length === 2);
  }

  // Dislike movie-2001 for maple-nora -> per-profile only (maple-milo unaffected!), Search still finds it without any mark,
  // History shows thumb-down where watched has check and one press takes it off!
  svc.state.resetMutable();
  svc.state.setDisliked('maple-nora', 'movie-2001', true);

  // Search still finds movie-2001 without any mark!
  const deskSearch = await openApp('/?view=desktop&profile=maple-nora#/search', { storedEntries: entries });
  await waitUntil(() => deskSearch.screen.querySelector('.search-input'));
  const input = deskSearch.screen.querySelector('.search-input');
  input.value = 'Lantern';
  input.fire('input');
  await waitUntil(() => deskSearch.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'));
  const searchCard = deskSearch.screen.querySelectorAll('.card').find((c) => c.dataset.id === 'movie-2001');
  assert.equal(searchCard.querySelector('.ep-check'), null, 'search card has no mark');
  assert.equal(searchCard.querySelector('.icon'), null, 'search card has no thumb-down mark');

  // History shows movie-2001 with thumb-down button (is-disliked); one press takes it off!
  svc.state.historyBuilder = (profileId, from, buildTitles) => ({
    items: [
      { id: 'movie-2001', watched_at: Date.UTC(2025, 11, 5), is_watched: false, is_disliked: svc.state.isDisliked(profileId, 'movie-2001'), at: 0, episodes: null, last: null },
      { id: 'movie-2004', watched_at: Date.UTC(2025, 11, 3), is_watched: true, is_disliked: false, at: 0, episodes: null, last: null },
    ],
    next: null,
    titles: buildTitles(['movie-2001', 'movie-2004'], 'en', false),
  });
  const hist = await openApp('/?view=desktop&profile=maple-nora#/history', { storedEntries: [...deskSearch.stored.entries()] });
  await waitUntil(() => hist.screen.querySelectorAll('.history-row').length === 2);
  const dislikedRow = hist.screen.querySelectorAll('.history-row')[0];
  const thumbBtn = dislikedRow.querySelector('.history-check');
  assert.ok(thumbBtn.classList.contains('is-disliked'), 'disliked history item shows thumb-down');
  assert.equal(thumbBtn.getAttribute('aria-label'), 'Not for me');
  thumbBtn.click();
  assert.equal(thumbBtn.classList.contains('is-disliked'), false, 'one press takes dislike off');
  assert.ok(dislikedRow.classList.contains('is-dimmed'), 'row dims in place');
  await waitUntil(() => svc.state.dislikePuts.some((p) => p.id === 'movie-2001' && p.on === false));

  // Playing a disliked title asks nothing; when service clears dislike, next answer updates button!
  svc.state.setDisliked('maple-nora', 'movie-2001', true);
  const fake = createFakePlayer({ platform: 'web' });
  const titlePage = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: [...deskSearch.stored.entries()], couchPlayer: fake });
  await waitUntil(() => titlePage.screen.querySelector('.btn-dislike')?.classList.contains('is-disliked-on'));
  titlePage.screen.querySelector('.btn-main').click();
  assert.equal(titlePage.screen.querySelector('.ask'), null, 'playing a disliked title asks nothing');
  await waitUntil(() => svc.state.playStarts.length >= 1);
  // Service clears dislike -> returning to title page shows button unfilled!
  svc.state.setDisliked('maple-nora', 'movie-2001', false);
  titlePage.press('Escape');
  await waitUntil(() => titlePage.screen.querySelector('.btn-dislike') && !titlePage.screen.querySelector('.btn-dislike').classList.contains('is-disliked-on'));

  // Per-profile isolation: maple-milo still sees movie-2001 when maple-nora dislikes it!
  svc.state.setDisliked('maple-nora', 'movie-2001', true);
  const miloHome = await openApp('/?view=desktop&profile=maple-milo#/home', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => miloHome.screen.querySelectorAll('.card-box').length >= 4);
  assert.ok(miloHome.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'), 'dislike is per profile');

  // Sample mode (?demo=1) stand-in works on Title & Pick too!
  const demoTitle = await openApp('/?demo=1&view=desktop&profile=alex#/title/sintel');
  await waitUntil(() => demoTitle.screen.querySelector('.btn-dislike'));
  demoTitle.screen.querySelector('.btn-dislike').click();
  assert.ok(demoTitle.screen.querySelector('.btn-dislike').classList.contains('is-disliked-on'));
  demoTitle.screen.querySelector('.btn-dislike').click();
  assert.equal(demoTitle.screen.querySelector('.btn-dislike').classList.contains('is-disliked-on'), false);
});

test('1d. Not for me only touches suggestions: Continue watching and Saved keep the title, before and after the service answers', async () => {
  svc.state.resetMutable();
  svc.state.homeBuilder = (profileId, payload, buildTitles) => {
    const off = (list) => list.filter((id) => !svc.state.isDisliked(profileId, id));
    return {
      ...payload,
      hero: { id: 'movie-2001', reason: 'continue' },
      rows: [
        { id: 'continue', name: { key: 'continue_watching' }, titles: ['movie-2001', 'movie-2004'] },
        { id: 'for_you', name: { key: 'for_you' }, titles: off(['movie-2001', 'movie-2007']) },
      ],
      titles: buildTitles(['movie-2001', 'movie-2004', 'movie-2007'], 'en', false),
    };
  };
  const idsIn = (page, row) => rowById(page, row)?.querySelectorAll('.card').map((c) => c.dataset.id) ?? [];
  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => idsIn(page, 'for_you').length === 2 && svc.state.requests.some((r) => r.path === '/api/health'));

  const rowOf = (node) => node.closest('.row')?.dataset.row;
  while (rowOf(focused(page)) !== 'continue') page.press('ArrowDown');
  assert.equal(focused(page).dataset.id, 'movie-2001', 'standing on the card in Continue watching');
  page.window.fire('keydown', { key: 'ContextMenu', target: focused(page) });
  await waitUntil(() => page.screen.querySelector('.ask-buttons'));
  page.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Not for me').click();

  assert.deepEqual(idsIn(page, 'continue'), ['movie-2001', 'movie-2004'], 'stays in Continue watching');
  assert.deepEqual(idsIn(page, 'for_you'), ['movie-2007'], 'leaves the suggestions at once');
  assert.equal(focused(page).dataset.id, 'movie-2001', 'you keep standing where you were');
  assert.equal(rowOf(focused(page)), 'continue');
  await waitUntil(() => svc.state.dislikePuts.length === 1);
  await waitMs(60);
  assert.deepEqual(idsIn(page, 'continue'), ['movie-2001', 'movie-2004'], 'still there after the next answer');

  svc.state.setDisliked('maple-nora', 'movie-2001', true);
  const saved = await openApp('/?view=desktop&profile=maple-nora#/saved', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => saved.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'));

  const demo = await openApp('/?demo=1&view=desktop&profile=alex#/home');
  const first = () => demo.screen.querySelectorAll('.row')[0].querySelectorAll('.card').map((c) => c.dataset.id);
  await waitUntil(() => demo.screen.querySelectorAll('.row').length > 1);
  const before = first();
  demo.screen.querySelectorAll('.row')[0].querySelector('.card-dots').click();
  demo.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Not for me').click();
  assert.deepEqual(first(), before, 'the sample keeps its Continue watching too');
});

test('1e. A newer page on an older service: films play, nothing shows that the service cannot do, and it appears by itself once it can', async () => {
  svc.state.resetMutable();
  svc.state.can = [];
  const rail = (page) => page.screen.querySelectorAll('.rail-item').map((b) => b.textContent).join();
  const plays = () => svc.state.playStarts.filter((p) => !p.body.early).map((p) => p.body);
  const player = createFakePlayer();
  const old = await openApp('/?view=tv&profile=maple-nora#/title/movie-2001', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => old.screen.querySelector('.btn-main') && svc.state.requests.some((r) => r.path === '/api/health'));
  await waitMs(40);
  assert.equal(old.screen.querySelector('.btn-watched'), null);
  assert.equal(old.screen.querySelector('.btn-dislike'), null);
  assert.ok(!/History/.test(rail(old)), 'no History in the menu');
  // An older service plays nothing for a page that tells it where a film was picked.
  old.screen.querySelector('.btn-main').click();
  await waitUntil(() => player.calls.some((c) => c.method === 'load'));
  assert.ok(plays().length && plays().every((body) => !('from' in body)));
  diary.error('an error on an older service');
  assert.equal((await diary.flush()).ok, false, 'the logbook waits on the device');
  assert.ok(!svc.state.requests.some((r) => /^\/api\/(shown|watched|history|dislike|diary)/.test(r.path)), 'and nothing is asked that is not there');

  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary'];
  svc.state.playStarts.length = 0;
  const newer = createFakePlayer();
  const next = await openApp('/?view=tv&profile=maple-nora#/title/movie-2001', { storedEntries: [...old.stored.entries()], couchPlayer: newer });
  await waitUntil(() => next.screen.querySelector('.btn-watched') && next.screen.querySelector('.btn-dislike'));
  assert.ok(/History/.test(rail(next)));
  next.screen.querySelector('.btn-main').click();
  await waitUntil(() => newer.calls.some((c) => c.method === 'load'));
  assert.equal(plays()[0].from.row, 'title');
  diary.error('an error on a newer service');
  assert.equal((await diary.flush()).ok, true, 'the logbook is sent now');
});

test('1f. A hidden person is not on "Who\'s watching?", and nobody else gets another face because of it', async () => {
  const seen = async (owner) => {
    svc.state.resetMutable();
    svc.state.owner = owner;
    const page = await openApp('/?view=tv', { storedEntries: deviceEntries('maple').entries });
    await waitUntil(() => page.screen.querySelectorAll('.person').length > 0);
    return page.screen.querySelectorAll('.person').map((b) => [b.textContent, b.querySelector('.avatar').dataset.animal]);
  };
  const names = (people) => people.map(([name]) => name).join().replace(/Continue as |^\s+/g, '');
  // An older service only lists everybody: the account of the household itself is no person when there are people in it.
  const older = await seen({});
  assert.ok(!/The house itself/.test(names(older)), names(older));
  assert.equal(older.length, 2);
  // A newer one says who is hidden, and an owner who is not hidden is simply one of them.
  const hidden = await seen({ is_hidden: true });
  assert.deepEqual(hidden, older);
  const shown = await seen({ is_hidden: false });
  assert.equal(shown.length, 3);
  assert.ok(/The house itself/.test(names(shown)));
  const face = (people, name) => people.find(([text]) => text.includes(name))?.[1];
  for (const name of ['Nora', 'Milo']) assert.equal(face(shown, name), face(hidden, name), name);
});

// ---------------------------------------------------------------------------
// 2. A DEVICE THAT IS DISCONNECTED FORGETS ITS LOGBOOK
// ---------------------------------------------------------------------------

test('2. 401 onUnauthorized AND normal disconnect both clear localStorage logbook before anything is sent with a new token', async () => {
  // Case A: HTTP 401 unknown_device clears waiting old-household logbook lines!
  const oldLogbook = JSON.stringify({
    ring: [{ at: 1000, kind: 'step', what: 'open', screen: 'home', id: 'old-maple-secret' }],
    outbox: [{ at: 1000, kind: 'error', message: 'old household maple error', screen: 'home' }],
    pendingTrouble: { screen: 'home', words: 'old household trouble' },
  });
  const storedA = [
    ['couch-device', JSON.stringify({ token: 'revoked-token'.padEnd(64, '0'), household: 'maple', images: IMAGES_PREFIX })],
    ['couch-diary', oldLogbook],
    ['couch-diary-alive', JSON.stringify({ at: 1000, screen: 'home' })],
  ];
  const page401 = await openApp('/?view=desktop#/home', { storedEntries: storedA });
  await waitUntil(() => page401.screen.querySelector('.connect-input'));
  assert.equal(page401.stored.get('couch-diary'), undefined, '401 removes old household logbook from localStorage');
  assert.equal(page401.stored.get('couch-diary-alive'), undefined, '401 removes alive marker from localStorage');
  assert.ok(!diary.outbox().some((e) => String(e.message ?? '').includes('old household')), 'old outbox cleared from memory');

  // Reconnect with a DIFFERENT household (SOLO_CODE) -> zero old-household lines sent to POST /api/diary!
  svc.state.diaryReports.length = 0;
  const input = page401.screen.querySelector('.connect-input');
  input.value = SOLO_CODE;
  input.fire('input');
  await waitUntil(() => page401.screen.querySelectorAll('.row').length >= 1);
  await waitMs(80);
  const sentPayloadStr = JSON.stringify(svc.state.diaryReports);
  assert.ok(!sentPayloadStr.includes('old household'), 'never sends old household diary entries with new token');
  assert.ok(!sentPayloadStr.includes('old-maple-secret'), 'never sends old household ring entries with new token');

  // Case B: "Log out" on the own page also clears waiting logbook before reconnecting!
  const { entries } = deviceEntries('maple');
  const pageDisc = await openApp('/?view=desktop&profile=maple-nora#/settings', {
    storedEntries: [
      ...entries,
      ['couch-diary', oldLogbook],
      ['couch-diary-alive', JSON.stringify({ at: 1000, screen: 'about' })],
    ],
  });
  await waitUntil(() => pageDisc.screen.querySelector('.me-logout'));
  diary.error('maple pre-disconnect error');
  pageDisc.screen.querySelector('.me-logout').click();
  await waitUntil(() => pageDisc.screen.querySelector('.ask-buttons'));
  pageDisc.screen.querySelector('.ask-buttons').querySelectorAll('button')[0].click();
  await waitUntil(() => pageDisc.screen.querySelector('.connect-input'));
  assert.equal(pageDisc.stored.get('couch-diary'), undefined, 'disconnect removes logbook from localStorage');
  assert.equal(pageDisc.stored.get('couch-diary-alive'), undefined, 'disconnect removes alive marker');

  svc.state.diaryReports.length = 0;
  const input2 = pageDisc.screen.querySelector('.connect-input');
  input2.value = SOLO_CODE;
  input2.fire('input');
  await waitUntil(() => pageDisc.screen.querySelectorAll('.row').length >= 1);
  await waitMs(80);
  const sent2 = JSON.stringify(svc.state.diaryReports);
  assert.ok(!sent2.includes('maple pre-disconnect error') && !sent2.includes('old household'), 'no old lines sent after normal disconnect');
});

// ---------------------------------------------------------------------------
// 3. LIVE TV ON TV TOP FADE & OLD-TV CSS RULES
// ---------------------------------------------------------------------------

test('3. Live TV TV top fade over 52 px (no filter/mask/inset) and old-TV CSS rules hold', () => {
  const liveCss = readFileSync(new URL('../site/css/live.css', import.meta.url), 'utf8');
  const fadeRule = liveCss.match(/\.tv \.live-window::after\s*\{([^}]+)\}/);
  assert.ok(fadeRule, '.tv .live-window::after exists in css/live.css');
  const body = fadeRule[1];
  assert.match(body, /position:\s*absolute/);
  assert.match(body, /top:\s*0/);
  assert.match(body, /height:\s*52px/);
  assert.match(body, /linear-gradient\(180deg,\s*#000\s+\d+px,\s*transparent(?:\s+48px)?\)/);
  assert.match(body, /pointer-events:\s*none/);
  assert.ok(!/filter:|mask/i.test(body), 'no filter or mask on old TVs');

  // Check old-TV rules across css/live.css, css/waiting.css, css/more.css:
  for (const name of ['live.css', 'waiting.css', 'more.css']) {
    const css = readFileSync(new URL(`../site/css/${name}`, import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    assert.ok(!/:is\(/.test(css), `${name}: no :is()`);
    assert.ok(!/\binset\s*:/.test(css), `${name}: no inset`);
    for (const [, sel, decl] of css.matchAll(/^([^{}@\n]+)\{([^}]*)\}/gm)) {
      if (/\.tv\b/.test(sel)) {
        assert.ok(!/:focus-visible/.test(sel), `${name}: no :focus-visible in .tv rule (${sel.trim()})`);
        const gapMatch = decl.match(/\bgap:\s*([^;]+)/);
        if (gapMatch && !/grid-template/.test(decl)) {
          assert.equal(gapMatch[1].trim(), '0', `${name}: no non-zero gap in .tv flex row (${sel.trim()})`);
        }
      }
    }
  }
});

// ---------------------------------------------------------------------------
// 4. FETCHING WAITING SCREEN ACROSS ALL 3 VIEWS
// ---------------------------------------------------------------------------

test('4. Fetching screen works on TV, desktop & phone: 0.095 -> 10% (whole, never goes back), null -> no percent, moods, "Stop waiting" is ONLY button, starts by itself', async (t) => {
  const waitingCss = readFileSync(new URL('../site/css/waiting.css', import.meta.url), 'utf8');
  assert.match(waitingCss, /\.loading\.is-fetching \.loading-back\s*\{\s*display:\s*none;/, 'loading-back hidden during fetching');

  // Enable mock timers ONCE for the whole test (re-enabling after reset corrupts undici's pooled timers in Node 22).
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1700000000000 });
  try {
    for (const view of ['tv', 'desktop', 'phone']) {
      // Phase A: numeric progress 0.095 -> 10% (whole), 0.06 never goes back, 0.48 -> 48%, ready -> starts by itself.
      const startNow = Date.now();
      svc.state.resetMutable();
      svc.state.requests.length = 0;
      svc.state.fetchingPlan = [
        { status: 'fetching', since: startNow, progress: 0.095 },
        { status: 'fetching', since: startNow, progress: 0.06 }, // lower -> MUST NOT go backwards!
        { status: 'fetching', since: startNow, progress: 0.48 },
        { status: 'ready' },
      ];
      const fake = createFakePlayer({ platform: view === 'tv' ? 'tizen' : 'web' });
      const page = await openApp(`/?view=${view}&profile=maple-nora#/play/movie-2001`, { storedEntries: deviceEntries('maple').entries, couchPlayer: fake });
      for (let i = 0; i < 80 && !page.screen.querySelector('.wait-fetch'); i++) await waitMs(10);

      const loading = page.screen.querySelector('.loading');
      assert.ok(loading.classList.contains('is-fetching'), `${view}: is-fetching`);
      assert.equal(loading.querySelector('.wait-line').textContent, 'Getting this movie ready');
      assert.equal(loading.querySelector('.wait-percent').textContent, '10%', `${view}: 0.095 -> 10% (whole percent)`);
      assert.equal(loading.querySelector('.wait-quiet').textContent, 'It starts by itself. You can do something else — it will stay ready.');

      // "Stop waiting" is the ONLY visible button inside .loading (.loading-back is hidden via CSS).
      const waitBtns = loading.querySelector('.wait-fetch').querySelectorAll('button');
      assert.deepEqual(waitBtns.map((b) => b.textContent), ['Stop waiting'], `${view}: "Stop waiting" is the only button`);

      // Next poll (0.06) MUST NOT go backwards!
      const pollCount = () => svc.state.requests.filter((r) => r.method === 'GET' && r.path.startsWith('/api/play/')).length;
      const beforePoll1 = pollCount();
      t.mock.timers.tick(3000);
      for (let i = 0; i < 80 && pollCount() <= beforePoll1; i++) await waitMs(5);
      await waitMs(40);
      assert.equal(loading.querySelector('.wait-percent').textContent, '10%', `${view}: percent never goes back`);

      // Next poll (0.48) advances to 48%!
      const beforePoll2 = pollCount();
      t.mock.timers.tick(3000);
      for (let i = 0; i < 80 && (pollCount() <= beforePoll2 || loading.querySelector('.wait-percent').textContent !== '48%'); i++) await waitMs(5);
      assert.equal(loading.querySelector('.wait-percent').textContent, '48%', `${view}: advances to 48% (polls=${pollCount()})`);

      // Ready poll -> face switches to ready & movie starts by itself!
      t.mock.timers.tick(3000);
      for (let i = 0; i < 80 && fake.calls.filter((c) => c.method === 'load').length < 1; i++) await waitMs(5);
      assert.equal(loading.querySelector('.wait-buddy').dataset.mood, 'ready', `${view}: ready mood`);
      assert.equal(fake.calls.filter((c) => c.method === 'load').length, 1, `${view}: starts by itself when ready`);
      page.press('Escape');
      await waitMs(25);

      // Phase B: progress null -> no percent, moods curious -> 20s annoyed -> 60s fainted, "Stop waiting" leaves without DELETE!
      const nullNow = Date.now();
      svc.state.resetMutable();
      svc.state.requests.length = 0;
      svc.state.fetchingPlan = Array.from({ length: 30 }, () => ({ status: 'fetching', since: nullNow, progress: null }));
      const fakeNull = createFakePlayer({ platform: view === 'tv' ? 'tizen' : 'web' });
      const pageNull = await openApp(`/?view=${view}&profile=maple-nora#/play/movie-2001`, { storedEntries: deviceEntries('maple').entries, couchPlayer: fakeNull });
      for (let i = 0; i < 80 && !pageNull.screen.querySelector('.wait-fetch'); i++) await waitMs(10);
      const fetchEl = pageNull.screen.querySelector('.wait-fetch');
      assert.equal(fetchEl.querySelector('.wait-known').hidden, true, `${view}: no percent when progress is null`);
      assert.equal(fetchEl.querySelector('.wait-elapsed').hidden, false);
      assert.equal(fetchEl.querySelector('.wait-elapsed').textContent, 'Less than a minute');
      assert.equal(fetchEl.querySelector('.wait-buddy').dataset.mood, 'curious');

      t.mock.timers.tick(ANNOYED_MS);
      assert.equal(fetchEl.querySelector('.wait-buddy').dataset.mood, 'annoyed', `${view}: annoyed after 20s`);
      t.mock.timers.tick(FAINTED_MS - ANNOYED_MS);
      assert.equal(fetchEl.querySelector('.wait-buddy').dataset.mood, 'fainted', `${view}: lying down after 60s`);
      assert.equal(fetchEl.querySelector('.wait-elapsed').textContent, '1 minute');

      // Press "Stop waiting" (Enter on TV, click on desktop/phone) -> leaves without cancelling on server!
      const cancelsBefore = svc.state.cancelledPlays.length;
      if (view === 'tv') pageNull.press('Enter');
      else fetchEl.querySelector('.wait-stop').click();
      await waitMs(25);
      assert.equal(pageNull.screen.querySelector('.wait-fetch'), null, `${view}: Stop waiting leaves waiting screen`);
      assert.equal(svc.state.cancelledPlays.length, cancelsBefore, `${view}: Stop waiting does not cancel server fetch`);
    }

    // Dutch fetching strings word for word (movie & episode):
    const nlNow = Date.now();
    svc.state.resetMutable();
    svc.state.requests.length = 0;
    svc.state.fetchingPlan = Array.from({ length: 10 }, () => ({ status: 'fetching', since: nlNow, progress: null }));
    const nlEntries = [
      ...deviceEntries('maple').entries,
      ['couch-lang', 'nl'],
    ];
    const nlPage = await openApp('/?view=tv&profile=maple-milo#/play/movie-2001', { storedEntries: nlEntries, couchPlayer: createFakePlayer({ platform: 'tizen' }) });
    for (let i = 0; i < 80 && !nlPage.screen.querySelector('.wait-fetch'); i++) await waitMs(10);
    const nlFetch = nlPage.screen.querySelector('.wait-fetch');
    assert.equal(nlFetch.querySelector('.wait-line').textContent, 'We halen deze film op');
    assert.equal(nlFetch.querySelector('.wait-elapsed').textContent, 'Minder dan een minuut');
    assert.equal(nlFetch.querySelector('.wait-quiet').textContent, 'Het start vanzelf. Je kunt iets anders doen, hij blijft klaarstaan.');
    assert.equal(nlFetch.querySelector('.wait-stop').textContent, 'Stoppen met wachten');
    t.mock.timers.tick(FAINTED_MS);
    assert.equal(nlFetch.querySelector('.wait-elapsed').textContent, '1 minuut');
    nlPage.press('Enter');
    await waitMs(25);
  } finally {
    t.mock.timers.reset();
  }
});

// ---------------------------------------------------------------------------
// 5. CHROMECAST TV WALK (?view=tv&chrome=0) WITH ONLY ARROWS, OK, BACK, HOME
//    + CouchAndroid.about() UPDATE LINE
// ---------------------------------------------------------------------------

test('5. Chromecast TV walk (?view=tv&chrome=0) using ONLY arrows, OK, Back, Home + CouchAndroid.about() update line', async () => {
  svc.state.hasLiveTv = true;
  const fake = createFakePlayer({ platform: 'android', canPlayLive: true });
  const androidBridge = {
    about: () => JSON.stringify({ update_waiting: '1.9.0', updates_allowed: true }),
  };

  // Start disconnected at ?view=tv&chrome=0 -> code screen with 8 boxes and OSK field, no pad, no preview bar!
  const tv = await openApp('/?view=tv&chrome=0', { couchPlayer: fake, couchAndroid: androidBridge });
  await waitUntil(() => tv.screen.querySelector('.connect-boxes'));
  assert.equal(document.querySelector('#deck'), null, 'no preview bar with chrome=0');
  assert.equal(tv.screen.querySelector('.connect-pad'), null, 'no on-screen code pad');
  const codeInput = tv.screen.querySelector('.connect-boxes').querySelector('.tv-field-input');
  assert.ok(codeInput, 'real input over the 8 boxes');

  // Type first char, clear it, then type all 8 chars of FAMILY_CODE into the field!
  codeInput.value = 'A';
  codeInput.fire('input');
  assert.equal(store.code, 'A');
  codeInput.value = '';
  codeInput.fire('input');
  assert.equal(store.code, '', 'clearing input clears the code');
  codeInput.value = FAMILY_CODE;
  codeInput.fire('input');

  // 1. Who's watching -> choose Nora with OK!
  await waitUntil(() => tv.screen.querySelectorAll('.person').length === 2);
  tv.press('ArrowRight', 'ArrowLeft', 'Enter');

  // 2. Home -> navigate rows with arrows, open Title page of series-2002 (from Series for you row)!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);
  // Move down to Series for you (row 2) -> move right to series-2002 -> Enter opens Title page!
  tv.press('ArrowDown', 'ArrowDown'); // movies -> series
  while (focused(tv)?.dataset?.id !== 'series-2002') tv.press('ArrowRight');
  tv.press('Enter');

  // 3. Title page -> switch Season 1 -> Season 2 -> Episode 1 -> play!
  await waitUntil(
    () => (tv.screen.querySelector('.pills')?.querySelectorAll('button').length ?? 0) >= 2,
    3500,
    () => `focused=${focused(tv)?.className}/${focused(tv)?.dataset?.id}/${focused(tv)?.textContent} text=${tv.screen.textContent.slice(0, 120)}`,
  );
  // Walk down through wrapped button line(s) to Season 1 pill
  let guard = 0;
  while (focused(tv)?.textContent !== 'Season 1' && guard++ < 5) tv.press('ArrowDown');
  assert.equal(focused(tv).textContent, 'Season 1');
  tv.press('ArrowRight'); // Season 2
  await waitUntil(() => tv.screen.textContent.includes('1. Winter Pier'));
  tv.press('ArrowDown'); // Episodes
  assert.match(focused(tv).textContent, /^1\. Winter Pier/);
  tv.press('Enter'); // Opens Player!

  // 4. Player: OK = pause/resume, Left/Right = jump, Down/Up = buttons bar + panel, Back = close!
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  fake.emit('time', { currentTime: 120, duration: 2800 });
  fake.emit('state', { state: 'playing' });
  await waitUntil(() => !tv.screen.querySelector('.loading'));

  tv.press('Enter'); // OK = pause
  assert.equal(fake.state.paused, true, 'OK pauses player');
  tv.press('Enter'); // OK = resume
  assert.equal(fake.state.paused, false, 'OK resumes player');
  tv.press('ArrowRight'); // jump +10s
  assert.ok(fake.calls.some((c) => c.method === 'seek' && c.s > 120), 'Right jumps forward');
  const afterFwd = fake.state.currentTime;
  tv.press('ArrowLeft'); // jump -10s
  assert.ok(fake.state.currentTime < afterFwd, 'Left jumps back');
  tv.press('ArrowDown'); // enter buttons bar
  assert.equal(focused(tv).getAttribute('aria-label'), 'Pause');
  tv.press('ArrowRight', 'ArrowRight', 'Enter'); // open Subtitles/Audio panel
  await waitUntil(() => tv.screen.querySelector('.panel'));
  tv.press('Escape'); // Back closes panel first
  assert.equal(tv.screen.querySelector('.panel'), null);
  tv.press('ArrowUp'); // Up returns to timeline
  tv.press('Escape'); // Back closes player -> back to Title page!
  await waitUntil(() => !tv.screen.querySelector('.player'));
  tv.press('Escape'); // Back leaves Title page -> back to Home!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  // Helper to jump via fixed TV rail using ONLY Arrows + OK!
  const openViaRail = (label) => {
    while (!tv.screen.querySelector('.rail.is-open')) tv.press('ArrowLeft');
    const items = tv.screen.querySelectorAll('.rail-item');
    const targetIdx = items.findIndex((n) => n.textContent.trim() === label);
    assert.ok(targetIdx >= 0, `rail item ${label} exists`);
    const curIdx = () => items.findIndex((n) => n.classList.contains('is-focus'));
    while (curIdx() < targetIdx) tv.press('ArrowDown');
    while (curIdx() > targetIdx) tv.press('ArrowUp');
    tv.press('Enter');
  };

  // 5. Live TV: enter via rail -> arrows on grid -> Enter plays -> Up zaps -> Back -> Back to chips -> Back to Home!
  openViaRail('Live TV');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 2);
  tv.press('ArrowRight', 'Enter');
  await waitUntil(() => tv.screen.querySelector('.player'));
  tv.press('ArrowUp');
  tv.press('Escape');
  await waitUntil(() => !tv.screen.querySelector('.player') && tv.screen.querySelector('.live-window'));
  tv.press('Escape'); // Back in tiles goes to chosen list chip
  tv.press('Escape'); // Back on chips returns to Home!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  // 6. Search: enter via rail -> type 'ha' into OSK field -> Done jumps to results -> Back -> Back to Home!
  openViaRail('Search');
  await waitUntil(() => tv.screen.querySelector('.search-menu') && tv.screen.querySelector('.tv-field-input'));
  assert.equal(tv.screen.querySelector('.keys'), null, 'no on-screen keyboard');
  const searchInput = tv.screen.querySelector('.tv-field-input');
  searchInput.value = 'ha';
  searchInput.fire('input');
  await waitUntil(() => tv.screen.querySelector('.search-window')?.querySelectorAll('.card').some((c) => c.dataset.id === 'series-2002'));
  tv.press('Enter'); // Done lands on first search result
  assert.ok(focused(tv).classList.contains('card'), 'reached search results after Done');
  tv.press('Escape'); // Back returns to field
  tv.press('Escape'); // Back leaves Search -> Home!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  // 7. Settings, Face picker & About (with CouchAndroid.about() quiet update line!):
  openViaRail('Nora');
  await waitUntil(() => tv.screen.querySelector('.me'));
  // The page opens on Switch person; the big picture is left of it. OK on it, pick an animal, Back -> still on Settings!
  assert.equal(focused(tv).classList.contains('me-switch'), true, 'the page opens on Switch person');
  tv.press('ArrowLeft', 'Enter');
  await waitUntil(() => tv.screen.querySelector('.face-grid'));
  tv.press('ArrowRight', 'Enter');
  tv.press('Escape');
  await waitUntil(() => tv.screen.querySelector('.me'));
  // Navigate down to About button and press OK!
  guard = 0;
  while (focused(tv)?.textContent !== 'About' && guard++ < 12) tv.press('ArrowDown');
  assert.equal(focused(tv).textContent, 'About');
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.about'));
  const updateEl = tv.screen.querySelector('.about-update');
  assert.ok(updateEl, 'About shows quiet update line when update_waiting & updates_allowed');
  assert.equal(updateEl.textContent, 'A new version is ready');
  assert.equal(updateEl.tagName, 'P', 'quiet line with nothing to press');
  tv.press('Escape'); // Back returns to Settings
  await waitUntil(() => tv.screen.querySelector('.me'));
  tv.press('Escape'); // Back returns to Home!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  // 8. History: enter via rail -> Right to check -> OK toggles -> Left -> Back to Home!
  openViaRail('History');
  await waitUntil(() => tv.screen.querySelectorAll('.history-row').length >= 3);
  tv.press('ArrowRight', 'Enter', 'ArrowLeft');
  tv.press('Escape'); // Back returns to Home!
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  // 9. Home button (app backgrounded): visibilitychange -> hidden keeps session and reopens cleanly on TV!
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  await waitUntil(() => tv.screen.querySelector('.opening'));

  // 10. Verify About update line gating: Dutch text, updates_allowed: false, update_waiting: null, absent CouchAndroid.
  const nlEntries = deviceEntries('maple').entries;
  const nlAbout = await openApp('/?view=tv&chrome=0&profile=maple-milo#/about', {
    storedEntries: nlEntries,
    couchAndroid: { about: () => ({ update_waiting: '2.0.0', updates_allowed: true }) },
  });
  await waitUntil(() => nlAbout.screen.querySelector('.about-update') && nlAbout.screen.getAttribute('lang') === 'nl');
  assert.equal(nlAbout.screen.querySelector('.about-update').textContent, 'Er staat een nieuwe versie klaar');

  for (const badAndroid of [
    { about: () => ({ update_waiting: '2.0.0', updates_allowed: false }) },
    { about: () => ({ update_waiting: null, updates_allowed: true }) },
    undefined,
  ]) {
    const noUp = await openApp('/?view=tv&chrome=0&profile=maple-nora#/about', { storedEntries: nlEntries, couchAndroid: badAndroid });
    await waitUntil(() => noUp.screen.querySelector('.about'));
    assert.equal(noUp.screen.querySelector('.about-update'), null, 'no update line unless both update_waiting and updates_allowed');
  }
});
