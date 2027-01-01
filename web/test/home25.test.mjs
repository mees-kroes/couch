// Tests for Home 25: new row names (20 languages), 2-line genres + chart popularity,
// `which_liked` tick row across TV/desktop/phone, and lazy TV rows for up to 18x15 cards.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { diary } from '../site/js/diary.js';
import { registerLanguage, resetLanguages, speak } from '../site/js/language.js';
import { chartLabel, quietLine } from '../site/js/library.js';
import { rowName } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { clearWatchedUndo } from '../site/js/watched.js';
import { clearSeenWhy } from '../site/js/why.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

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

const langFolder = new URL('../site/lang/', import.meta.url);
const ALL_LANGS = Object.fromEntries(
  readdirSync(langFolder)
    .filter((f) => /^[a-z]{2,3}\.json$/.test(f))
    .sort()
    .map((f) => [f.slice(0, -5), JSON.parse(readFileSync(new URL(f, langFolder), 'utf8'))]),
);

let svc;
let seq = 0;

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

async function openApp(path, { storedEntries = [] } = {}) {
  const page = install({ url: `${svc.origin}${path}` });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?h25=${seq++}`);
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');
const askButtons = (page) => page.screen.querySelector('.ask-buttons')?.querySelectorAll('button').map((b) => b.textContent) ?? [];
const dataRows = (page) => page.screen.querySelectorAll('.row').filter((r) => 'row' in r.dataset);
const rowById = (page, id) => dataRows(page).find((r) => r.dataset.row === id);

function make18Rows(allIds) {
  const slice15 = (offset) => Array.from({ length: 15 }, (_, i) => allIds[(offset + i) % allIds.length]);
  return [
    { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002', 'movie-2003', 'movie-2001'] },
    { id: 'new_at_home', name: { key: 'new_at_home' }, titles: slice15(1) },
    { id: 'top_nl', name: { key: 'top_in_country', values: { list: 'netflix', country: 'NL' } }, titles: slice15(2) },
    { id: 'which_liked', name: { key: 'which_liked' }, titles: slice15(3) },
    { id: 'genre_drama', name: { key: 'genre', values: { genre: 'drama' } }, titles: slice15(4) },
    { id: 'from_nl', name: { key: 'from_country', values: { country: 'NL' } }, titles: slice15(5) },
    { id: 'short_films', name: { key: 'short_films' }, titles: slice15(6) },
    { id: 'short_series', name: { key: 'short_series' }, titles: slice15(7) },
    { id: 'true_story', name: { key: 'true_story' }, titles: slice15(8) },
    { id: 'classics', name: { key: 'classics' }, titles: slice15(9) },
    { id: 'for_you', name: { key: 'for_you' }, titles: slice15(10) },
    { id: 'movies', name: { key: 'movies_for_you' }, titles: slice15(11) },
    { id: 'series', name: { key: 'series_for_you' }, titles: slice15(12) },
    { id: 'greats', name: { key: 'greats_for_you' }, titles: slice15(13) },
    { id: 'row_14', name: { key: 'genre', values: { genre: 'thriller' } }, titles: slice15(14) },
    { id: 'best', name: { key: 'best_now' }, titles: slice15(15) },
    { id: 'tonight', name: { key: 'movie_tonight' }, titles: slice15(16) },
    { id: 'streaming', name: { key: 'streaming_in_country', values: { country: 'NL' } }, titles: slice15(17) },
  ];
}

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  clearWatchedUndo();
  clearSeenWhy();
  resetLanguages();
});

// ---------------------------------------------------------------------------
// 1. NEW ROW NAMES & CHART TEXTS IN ALL 20 LANGUAGES
// ---------------------------------------------------------------------------

test('1. New row names and chart labels match Dutch & English specs and work across all 20 languages', () => {
  for (const [code, data] of Object.entries(ALL_LANGS)) registerLanguage(code, data);

  const cases = [
    [{ key: 'new_at_home' }, 'Net uit', 'Just out'],
    [{ key: 'genre', values: { genre: 'crime' } }, 'Misdaad', 'Crime'],
    [{ key: 'from_country', values: { country: 'NL' } }, 'Uit Nederland', 'From the Netherlands'],
    [{ key: 'short_films' }, 'Klaar in anderhalf uur', 'Done in an hour and a half'],
    [{ key: 'short_series' }, 'Korte series', 'Short series'],
    [{ key: 'true_story' }, 'Echt gebeurd', 'True stories'],
    [{ key: 'classics' }, 'Klassiekers', 'Classics'],
    [{ key: 'top_in_country', values: { list: 'netflix', country: 'NL' } }, 'Top 10 op Netflix in Nederland', 'Top 10 on Netflix in the Netherlands'],
    [{ key: 'which_liked' }, 'Welke vond je goed?', 'Which did you like?'],
  ];

  speak('nl');
  for (const [spec, expectedNl] of cases) assert.equal(rowName(spec), expectedNl, `nl ${spec.key}`);
  assert.equal(chartLabel({ chart: { list: 'netflix', country: 'NL', rank: 4 } }), 'Nummer 4 op Netflix in Nederland');
  assert.equal(chartLabel({ chart: { list: 'week' } }), 'Populair deze week');

  speak('en');
  for (const [spec, , expectedEn] of cases) assert.equal(rowName(spec), expectedEn, `en ${spec.key}`);
  assert.equal(chartLabel({ chart: { list: 'netflix', country: 'NL', rank: 4 } }), 'Number 4 on Netflix in the Netherlands');
  assert.equal(chartLabel({ chart: { list: 'week' } }), 'Popular this week');

  // Unknown list or invalid chart is ignored cleanly.
  assert.equal(rowName({ key: 'top_in_country', values: { list: 'other', country: 'NL' } }), '');
  assert.equal(chartLabel({ chart: { list: 'other', country: 'NL', rank: 1 } }), '');
  assert.equal(chartLabel({ chart: { list: 'netflix', country: 'NL', rank: 0 } }), '');
  assert.equal(chartLabel({ chart: null }), '');

  // All 20 languages: non-empty, no unreplaced {placeholders}, fits TV single-line row heading room (1740px at 28px).
  for (const code of Object.keys(ALL_LANGS)) {
    speak(code);
    for (const [spec] of cases) {
      const label = rowName(spec);
      assert.ok(label.length > 0 && !label.includes('{'), `${code} ${spec.key}: ${label}`);
      assert.ok(label.length * 28 * 0.6 <= 1740, `${code} ${spec.key} fits TV row heading: ${label}`);
    }
    const c1 = chartLabel({ chart: { list: 'netflix', country: 'NL', rank: 4 } });
    const c2 = chartLabel({ chart: { list: 'week' } });
    assert.ok(c1.includes('4') && !c1.includes('{'), `${code} chart.netflix: ${c1}`);
    assert.ok(c2.length > 0 && !c2.includes('{'), `${code} chart.week: ${c2}`);
  }
  resetLanguages();
});

// ---------------------------------------------------------------------------
// 2. TWO-LINE STAGE (LENGTH + KINDS/CHART) & TITLE PAGE QUIET LINE
// ---------------------------------------------------------------------------

test('2. Two-line takeover (length on line 1, genres + chart on line 2), title quietLine, no button jump, and older service unchanged', async () => {
  const makeHome = (profileId, payload, buildTitles) => {
    const ids = ['series-2002', 'series-2005', 'movie-2007', 'movie-2001', 'movie-2004'];
    const titles = buildTitles(ids, payload.language, true);
    titles['series-2005'].chart = { list: 'netflix', country: 'NL', rank: 4 };
    titles['movie-2007'].chart = { list: 'week' };
    titles['movie-2001'].chart = { list: 'unknown_chart', country: 'NL', rank: 1 };
    titles['movie-2004'].genres = [];
    delete titles['movie-2004'].chart;
    return {
      ...payload,
      hero: null,
      featured: ['series-2005', 'movie-2007', 'movie-2001'],
      rows: [
        { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
        { id: 'for_you', name: { key: 'for_you' }, titles: ['series-2005', 'movie-2007', 'movie-2001', 'movie-2004'] },
      ],
      titles,
    };
  };

  // TV: line 1 has rating + length only; line 2 (.kinds.quiet) has genres + chart; started & empty keep .kinds slot for height!
  svc.state.homeBuilder = makeHome;
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => rowById(tv, 'for_you'));

  // Row 0 is started (series-2002): no rating, no genres, but .kinds placeholder stays in DOM so Play button does not jump!
  const startedInfo = tv.screen.querySelector('.stage-info');
  assert.equal(startedInfo.querySelector('.length').textContent, '48m · 6 episodes left');
  assert.ok(startedInfo.querySelector('.kinds.quiet'), 'TV keeps .kinds element for steady height');
  assert.equal(startedInfo.querySelector('.kinds').textContent, '');
  assert.equal(startedInfo.querySelector('.kinds').getAttribute('aria-hidden'), 'true');

  // Row 1 card 0: series-2005 (netflix NL #4)
  tv.press('ArrowDown');
  await waitUntil(() => tv.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent.includes('Number 4'));
  assert.equal(tv.screen.querySelector('.stage-info').querySelector('.length').textContent, '4.552m an episode · 3 seasons');
  assert.equal(tv.screen.querySelector('.stage-info').querySelector('.kinds').textContent, 'Sci-fi, Mystery · Number 4 on Netflix in the Netherlands');
  assert.equal(tv.screen.querySelector('.stage-info').querySelector('.kinds').getAttribute('aria-hidden'), null);

  // Row 1 card 1: movie-2007 (week)
  tv.press('ArrowRight');
  await waitUntil(() => tv.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent.includes('Popular this week'));
  assert.equal(tv.screen.querySelector('.stage-info').querySelector('.kinds').textContent, 'Action, Adventure · Popular this week');

  // Row 1 card 2: movie-2001 (unknown chart ignored, at most 3 genres)
  tv.press('ArrowRight');
  await waitUntil(() => tv.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent === 'Adventure, Fantasy, Sci-fi');
  assert.ok(!tv.screen.querySelector('.stage-info').querySelector('.length').textContent.includes('Adventure'), 'genres no longer on line 1');

  // Row 1 card 3: movie-2004 (no genres, no chart -> empty .kinds slot kept!)
  tv.press('ArrowRight');
  await waitUntil(() => tv.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent === '');
  assert.ok(tv.screen.querySelector('.stage-info').querySelector('.kinds.quiet'), 'TV keeps empty .kinds slot when title has no genres or chart');

  // Desktop: same 2-line layout and steady .kinds slot!
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => rowById(desk, 'for_you'));
  const deskCards = rowById(desk, 'for_you').querySelectorAll('.card');
  deskCards[0].focus();
  await waitUntil(() => desk.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent.includes('Number 4'));
  assert.ok(!desk.screen.querySelector('.stage-info').querySelector('.length').textContent.includes('Sci-fi'));
  assert.equal(desk.screen.querySelector('.stage-info').querySelector('.kinds').textContent, 'Sci-fi, Mystery · Number 4 on Netflix in the Netherlands');
  deskCards[3].focus();
  await waitUntil(() => desk.screen.querySelector('.stage-info')?.querySelector('.kinds')?.textContent === '');
  assert.ok(desk.screen.querySelector('.stage-info').querySelector('.kinds.quiet'), 'desktop keeps empty .kinds slot so buttons never jump');

  // Phone: hero shows kinds + chart on line 2 when not started; omits .kinds when started!
  svc.state.homeBuilder = (profileId, payload, buildTitles) => {
    const base = makeHome(profileId, payload, buildTitles);
    return { ...base, rows: [base.rows[1]] }; // no continue row -> featured hero
  };
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelector('.slide-text')?.querySelector('.kinds')?.textContent.includes('Number 4'));
  assert.equal(phone.screen.querySelector('.slide-text').querySelector('.kinds').textContent, 'Sci-fi, Mystery · Number 4 on Netflix in the Netherlands');

  // Title page quietLine: popularity comes FIRST and cast makes room for it!
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await openApp(`/?view=${view}&profile=maple-nora#/title/series-2005`, { storedEntries: deviceEntries('maple') });
    await waitUntil(() => page.screen.querySelector('.quiet')?.textContent.includes('Number 4 on Netflix'));
    const q = page.screen.querySelector('.quiet').textContent;
    assert.ok(q.startsWith('Number 4 on Netflix in the Netherlands · 2020–2024 · Sci-fi, Mystery'), `${view}: ${q}`);
    assert.ok(!q.includes('Fleur Vos'), `${view}: cast dropped to make room for popularity`);
  }

  // Unit check: shorter chart ("Popular this week") still fits actor names that fit within 60 chars, drops overflow!
  speak('en');
  const shortChartLine = quietLine({
    year: '2023',
    genres: ['drama'],
    chart: { list: 'week' },
    cast: ['Ada Fox', 'Ben Owl', 'Very Long Actor Name Here'],
  });
  assert.equal(shortChartLine, 'Popular this week · 2023 · Drama · Ada Fox, Ben Owl');

  // Dutch title page check (maple-milo is Dutch)!
  const nlPage = await openApp('/?view=desktop&profile=maple-milo#/title/series-2005', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => nlPage.screen.getAttribute('lang') === 'nl' && nlPage.screen.querySelector('.quiet')?.textContent.includes('Nummer 4'));
  assert.ok(nlPage.screen.querySelector('.quiet').textContent.startsWith('Nummer 4 op Netflix in Nederland · 2020–2024'));

  // Older service (no chart): quietLine and stage look just like before!
  svc.state.can = ['watched', 'history', 'shown'];
  svc.state.homeBuilder = null;
  const oldTitle = await openApp('/?view=desktop&profile=maple-nora#/title/series-2005', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => oldTitle.screen.querySelector('.quiet')?.textContent.includes('Fleur Vos'));
  assert.equal(oldTitle.screen.querySelector('.quiet').textContent, '2020–2024 · Sci-fi, Mystery · Fleur Vos, Lars Hendriks');
});

// ---------------------------------------------------------------------------
// 3. `which_liked` ROW ACROSS TV, DESKTOP AND PHONE
// ---------------------------------------------------------------------------

test('3a. which_liked is hidden when /api/health lacks "elsewhere", and shown with pre-ticked is_watched items when advertised', async () => {
  const buildWithWhichLiked = (profileId, payload, buildTitles) => {
    const ids = ['series-2002', 'movie-2001', 'movie-2004', 'series-2005', 'movie-2007'];
    const titles = buildTitles(ids, payload.language, true);
    titles['movie-2004'].is_watched = true;
    return {
      ...payload,
      rows: [
        { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
        { id: 'for_you', name: { key: 'for_you' }, titles: ['movie-2001', 'series-2005'] },
        { id: 'which_liked', name: { key: 'which_liked' }, titles: ['movie-2004', 'movie-2001', 'movie-2007'] },
      ],
      titles,
    };
  };

  // Older service without "elsewhere" in /api/health can: row is NOT shown at all!
  svc.state.can = ['watched', 'history', 'shown', 'dislike'];
  svc.state.homeBuilder = buildWithWhichLiked;
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await openApp(`/?view=${view}&profile=maple-nora#/home`, { storedEntries: deviceEntries('maple') });
    await waitUntil(() => rowById(page, 'for_you') && svc.state.requests.some((r) => r.path === '/api/health'));
    assert.equal(rowById(page, 'which_liked'), undefined, `${view}: which_liked hidden without elsewhere capability`);
  }

  // With "elsewhere" in /api/health can: row is shown and movie-2004 (is_watched: true) starts ticked!
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'elsewhere'];
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await openApp(`/?view=${view}&profile=maple-nora#/home`, { storedEntries: deviceEntries('maple') });
    await waitUntil(() => rowById(page, 'which_liked'));
    const row = rowById(page, 'which_liked');
    assert.equal(row.querySelector('h2').textContent, 'Which did you like?', view);
    const cards = row.querySelectorAll('.card');
    assert.equal(cards.length, 3);
    assert.equal(cards[0].getAttribute('aria-pressed'), 'true', `${view}: is_watched starts ticked`);
    assert.ok(cards[0].classList.contains('is-ticked'));
    assert.ok(cards[0].querySelector('.card-tick'), `${view}: has round tick mark`);
    assert.equal(cards[1].getAttribute('aria-pressed'), 'false', `${view}: unwatched starts unticked`);
    assert.equal(cards[1].classList.contains('is-ticked'), false);
  }
});

test('3b. which_liked interactions on TV, desktop & phone: tick/untick, no Play on TV stage, context menu Open first, rollback, rapid-press serialization, background refresh & diary', async (t) => {
  let version = 1;
  svc.state.homeBuilder = (profileId, payload, buildTitles) => {
    const ids = ['series-2002', 'movie-2001', 'movie-2004', 'series-2005', 'movie-2007', 'movie-2008', 'movie-2009'];
    const titles = buildTitles(ids, payload.language, true);
    titles['movie-2004'].is_watched = true;
    const otherTitles = version === 1 ? ['movie-2001', 'series-2005'] : ['movie-2008', 'movie-2009'];
    const likedTitles = version === 1 ? ['movie-2004', 'movie-2001', 'movie-2007'] : ['movie-2009'];
    return {
      ...payload,
      rows: [
        { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
        { id: 'for_you', name: { key: 'for_you' }, titles: otherTitles },
        { id: 'which_liked', name: { key: 'which_liked' }, titles: likedTitles },
      ],
      titles,
    };
  };

  // --- TV ---
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => rowById(tv, 'which_liked'));
  // Normal row (for_you) HAS Play button in stage.
  tv.press('ArrowDown');
  await waitUntil(() => tv.screen.querySelector('.stage-actions')?.hidden === false);
  assert.ok(tv.screen.querySelector('.stage-actions').querySelector('.btn-main'), 'normal row shows Play button');

  // Move down to which_liked row -> big picture shows title WITHOUT Play button!
  tv.press('ArrowDown');
  await waitUntil(() => focused(tv)?.closest('.row')?.dataset.row === 'which_liked');
  await waitUntil(() => tv.screen.querySelector('.stage-actions')?.hidden === true);
  assert.ok(tv.screen.querySelector('.stage-info').querySelector('.logo') || tv.screen.querySelector('.stage-info').querySelector('.logo-text'), 'stage still shows title');

  // Move to unticked card (movie-2001) and press OK -> ticks immediately, sends {watched:true, elsewhere:true}, updates other rows while keeping which_liked frozen!
  tv.press('ArrowRight');
  assert.equal(focused(tv).dataset.id, 'movie-2001');
  version = 2;
  const diaryBefore = diary.entries().length;
  tv.press('Enter');
  assert.equal(focused(tv).getAttribute('aria-pressed'), 'true', 'TV ticks at once');
  assert.ok(focused(tv).classList.contains('is-ticked'));
  await waitUntil(() => svc.state.watchedPuts.length === 1);
  assert.deepEqual(svc.state.watchedPuts[0], { profile: 'maple-nora', id: 'movie-2001', body: { watched: true, elsewhere: true } });

  // Background home renewal updates for_you row to movie-2008/2009, while which_liked stays at its 3 original cards!
  await waitUntil(() => rowById(tv, 'for_you')?.querySelectorAll('.card').map((c) => c.dataset.id).join(',') === 'movie-2008,movie-2009');
  assert.deepEqual(rowById(tv, 'which_liked').querySelectorAll('.card').map((c) => c.dataset.id), ['movie-2004', 'movie-2001', 'movie-2007'], 'which_liked stays untouched until leaving Home');
  assert.equal(focused(tv).dataset.id, 'movie-2001', 'focus never moved off ticked card');

  // Diary recorded a step without the film's name!
  const newSteps = diary.entries().slice(diaryBefore).filter((e) => e.kind === 'step' && e.what === 'which_liked');
  assert.equal(newSteps.length, 1);
  assert.ok(!JSON.stringify(newSteps[0]).includes('Lantern Maker'), 'diary step never includes film name');

  // Second press takes tick back with {watched: false}!
  tv.press('Enter');
  assert.equal(focused(tv).getAttribute('aria-pressed'), 'false', 'TV unticks at once');
  await waitUntil(() => svc.state.watchedPuts.length === 2);
  assert.deepEqual(svc.state.watchedPuts[1], { profile: 'maple-nora', id: 'movie-2001', body: { watched: false } });

  // Holding OK 500ms opens menu with "Open its page" FIRST (and ONLY for which_liked)!
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    tv.down('Enter');
    t.mock.timers.tick(500);
    assert.equal(askButtons(tv)[0], 'Open its page', 'TV which_liked menu starts with Open its page');
    tv.up('Enter');
  } finally {
    t.mock.timers.reset();
  }
  // Pressing Enter on first menu line opens the title page; going Back to Home loads fresh which_liked (version 2)!
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.tv.is-title'));
  tv.press('Escape');
  await waitUntil(() => rowById(tv, 'which_liked')?.querySelectorAll('.card').map((c) => c.dataset.id).join(',') === 'movie-2009');

  // Normal row does NOT have "Open its page" in its context menu!
  tv.press('ArrowUp'); // for_you
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    tv.down('Enter');
    t.mock.timers.tick(500);
    assert.ok(!askButtons(tv).includes('Open its page'), 'normal row has no Open its page line');
    tv.up('Enter');
  } finally {
    t.mock.timers.reset();
  }
  tv.press('Escape');

  // --- Desktop: click ticks, dots & right-click open menu with "Open its page" first, refusal rolls back, rapid clicks serialize ---
  version = 1;
  svc.state.watchedPuts.length = 0;
  svc.state.maxConcurrentWatched.clear();
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => rowById(desk, 'which_liked'));
  const likedRow = rowById(desk, 'which_liked');
  const dCard = likedRow.querySelectorAll('.card')[1]; // movie-2001 (unticked)
  assert.equal(dCard.getAttribute('aria-pressed'), 'false');

  // Refusal rolls back quietly!
  svc.state.refuseWatched = true;
  dCard.click();
  assert.equal(dCard.getAttribute('aria-pressed'), 'true', 'answers immediately');
  await waitUntil(() => dCard.getAttribute('aria-pressed') === 'false');
  assert.equal(dCard.classList.contains('is-ticked'), false, 'refusal rolls tick back quietly');
  assert.equal(desk.screen.querySelector('.notice'), null, 'no loud error notice on quiet rollback');
  svc.state.refuseWatched = false;

  // Rapid presses (4 clicks with 60ms server delay -> ends unticked, NEVER 2 requests at once for same card!)
  svc.state.watchedDelayMs = 60;
  svc.state.watchedPuts.length = 0;
  dCard.click(); // true (starts req 1)
  dCard.click(); // false
  dCard.click(); // true
  dCard.click(); // false (final desired state = false)
  assert.equal(dCard.getAttribute('aria-pressed'), 'false');
  await waitUntil(() => svc.state.watchedPuts.length === 2, 2000);
  await waitMs(100);
  assert.equal(svc.state.maxConcurrentWatched.get('maple-nora:movie-2001'), 1, 'never two PUTs at once for same card');
  assert.deepEqual(svc.state.watchedPuts.map((w) => w.body), [
    { watched: true, elsewhere: true },
    { watched: false },
  ]);
  assert.equal(dCard.getAttribute('aria-pressed'), 'false');

  // Rapid 3 presses -> ends ticked with only 1 request!
  svc.state.watchedPuts.length = 0;
  dCard.click(); // true (starts req 1)
  dCard.click(); // false
  dCard.click(); // true (matches in-flight req 1!)
  await waitUntil(() => svc.state.watchedPuts.length === 1, 2000);
  await waitMs(100);
  assert.equal(svc.state.watchedPuts.length, 1, '3 rapid clicks coalesce to 1 PUT');
  assert.equal(dCard.getAttribute('aria-pressed'), 'true');
  svc.state.watchedDelayMs = 0;

  // Desktop 3-dots & right-click open menu with "Open its page" first!
  likedRow.querySelectorAll('.card-dots')[1].click();
  assert.equal(askButtons(desk)[0], 'Open its page', 'desktop dots menu starts with Open its page');
  desk.press('Escape');
  dCard.fire('contextmenu', { clientX: 200, clientY: 200, preventDefault() {} });
  assert.equal(askButtons(desk)[0], 'Open its page', 'desktop right-click menu starts with Open its page');
  desk.screen.querySelector('.ask-buttons').querySelectorAll('button')[0].click();
  await waitUntil(() => desk.screen.querySelector('.desk-title'));

  // --- Phone: tap ticks, long press opens menu with "Open its page" first ---
  svc.state.watchedPuts.length = 0;
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => rowById(phone, 'which_liked'));
  const pCard = rowById(phone, 'which_liked').querySelectorAll('.card')[2]; // movie-2007
  assert.equal(pCard.getAttribute('aria-pressed'), 'false');
  pCard.click();
  assert.equal(pCard.getAttribute('aria-pressed'), 'true', 'phone tap ticks immediately');
  await waitUntil(() => svc.state.watchedPuts.some((w) => w.id === 'movie-2007' && w.body.watched === true && w.body.elsewhere === true));

  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    pCard.fire('pointerdown', { pointerType: 'touch', clientX: 120, clientY: 240 });
    t.mock.timers.tick(500);
    assert.equal(askButtons(phone)[0], 'Open its page', 'phone long-press menu starts with Open its page');
  } finally {
    t.mock.timers.reset();
  }
  const first = phone.screen.querySelector('.ask-buttons').querySelectorAll('button')[0];
  first.fire('pointerdown', { pointerType: 'touch', clientX: 60, clientY: 640 });
  first.click();
  await waitUntil(() => phone.screen.querySelector('.phone-title'));
});

// ---------------------------------------------------------------------------
// 4. MANY ROWS (18 x 15) WITHOUT GETTING SLOW
// ---------------------------------------------------------------------------

test('4. 18 rows of 15 cards: at most 6 rows exist on open, holding Down walks all 18 rows to Back to the top, returning from row 14 restores card, background renew keeps place, pictures only near focus', async () => {
  const rows18 = make18Rows(svc.allIds);
  let renewPass = 1;
  svc.state.homeBuilder = (profileId, payload, buildTitles) => {
    const rows = rows18.map((r) => (r.id === 'new_at_home' && renewPass > 1 ? { ...r, titles: [...r.titles].reverse() } : r));
    return {
      ...payload,
      rows,
      titles: buildTitles(svc.allIds, payload.language, true),
    };
  };

  // --- TV ---
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => dataRows(tv).length >= 4);
  const initialRows = dataRows(tv);
  const initialCards = tv.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset);
  assert.ok(initialRows.length <= 6, `TV opened with ${initialRows.length} rows (must be <= 6)`);
  assert.ok(initialCards.length <= 6 * 15, `TV opened with ${initialCards.length} cards (must be <= 90)`);

  // Pictures load only near focus (row 0 & 1; row 3 has 0 loaded pictures)!
  const loadedIn = (rowEl) => rowEl.querySelectorAll('img.art').filter((img) => img.hasAttribute('src')).length;
  assert.equal(loadedIn(initialRows[initialRows.length - 1]), 0, 'far drawn row has zero loaded pictures');

  // Holding Down walks straight down through all 18 rows into Back to the top without hitting a false end!
  for (let step = 0; step < 18; step++) {
    tv.down('ArrowDown');
  }
  assert.equal(focused(tv).textContent, 'Back to the top', 'holding Down reaches Back to the top across all 18 rows');
  assert.equal(dataRows(tv).length, 18, 'all 18 rows materialized by the bottom');
  assert.ok(tv.screen.querySelector('.row-end')?.textContent.includes('That is everything for now'));

  // "Back to the top" returns to top row!
  tv.press('Enter');
  assert.equal(focused(tv).closest('.row').dataset.row, 'continue', 'Back to the top returns to row 0');

  // Navigate to row 14 (0-based index 14 -> 'row_14'), move right 5 cards, open title, press Back -> restores exact card in row 14!
  for (let step = 0; step < 14; step++) tv.press('ArrowDown');
  assert.equal(focused(tv).closest('.row').dataset.row, 'row_14');
  for (let c = 0; c < 5; c++) tv.press('ArrowRight');
  const chosenId = focused(tv).dataset.id;
  assert.equal(chosenId, rows18[14].titles[5]);

  // Verify far-away rows (row 0..10) have ZERO loaded pictures while on row 14, and row 14 loads only near col 5!
  const allRowsNow = dataRows(tv);
  for (let r = 0; r <= 10; r++) assert.equal(loadedIn(allRowsNow[r]), 0, `row ${r} unloaded while focused on row 14`);
  assert.ok(loadedIn(allRowsNow[14]) > 0 && loadedIn(allRowsNow[14]) < 15, 'row 14 loads only near focus');
  assert.equal(allRowsNow[14].querySelectorAll('img.art')[14].hasAttribute('src'), false, 'far right card of row 14 stays unloaded');

  // Open title page from row 14, then return via Back while background renewal modifies row 1!
  renewPass = 2;
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.tv.is-title'));
  tv.press('Escape');
  await waitUntil(() => focused(tv)?.closest('.row')?.dataset.row === 'row_14');
  assert.equal(focused(tv).dataset.id, chosenId, 'returning from title restores exact card in row 14');
  // Wait for background renewal to finish and verify focus is STILL on the exact same card in row 14!
  await waitUntil(() => rowById(tv, 'new_at_home')?.querySelectorAll('.card')[0]?.dataset.id === rows18[1].titles[14]);
  assert.equal(focused(tv).closest('.row').dataset.row, 'row_14', 'background renewal keeps row 14');
  assert.equal(focused(tv).dataset.id, chosenId, 'background renewal keeps exact card in row 14');

  // --- Desktop: 18 rows opens with <= 6 rows, scrolling adds more ---
  renewPass = 1;
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => dataRows(desk).length >= 4);
  assert.ok(dataRows(desk).length <= 6, `Desktop opened with ${dataRows(desk).length} rows (must be <= 6)`);
  const rowWatcher = [...(document.watchers ?? [])].find((w) => [...w.targets].some((el) => el.classList.contains('row-end')));
  assert.ok(rowWatcher, 'desktop observes .row-end for lazy rows');
  // A real watcher tells only of changes, so it looks again after every few rows until there are no more.
  let looks = rowWatcher.looks;
  rowWatcher.fn([{ isIntersecting: true }]);
  assert.equal(rowWatcher.looks, looks + 1, 'desktop looks again whether the end is still near');
  for (let i = 0; i < 6; i++) rowWatcher.fn([{ isIntersecting: true }]);
  assert.equal(dataRows(desk).length, 18, 'desktop loads all 18 rows on scroll');

  // --- Phone: 18 rows opens with <= 6 rows, scrolling adds more ---
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => dataRows(phone).length >= 4);
  assert.ok(dataRows(phone).length <= 6, `Phone opened with ${dataRows(phone).length} rows (must be <= 6)`);
  const phoneWatcher = [...(document.watchers ?? [])].find((w) => [...w.targets].some((el) => el.classList.contains('row-end')));
  assert.ok(phoneWatcher, 'phone observes .row-end for lazy rows');
  looks = phoneWatcher.looks;
  phoneWatcher.fn([{ isIntersecting: true }]);
  assert.equal(phoneWatcher.looks, looks + 1, 'phone looks again whether the end is still near');
  for (let i = 0; i < 6; i++) phoneWatcher.fn([{ isIntersecting: true }]);
  assert.equal(dataRows(phone).length, 17, 'phone loads all remaining 17 rows (Continue is hero)');
});

// ---------------------------------------------------------------------------
// 5. CSS RULES: KINDS ELLIPSIS/WRAP, CARD-TICK SIZES, CHROMIUM 56 TV SAFETY
// ---------------------------------------------------------------------------

test('5. CSS rules: kinds ellipsis on TV/desktop, 2-line clamp on phone, tick sizes (28/48/28), Chromium 56 TV safety', () => {
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');
  const deskCss = readFileSync(new URL('../site/css/desktop.css', import.meta.url), 'utf8');
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');
  const moreCss = readFileSync(new URL('../site/css/more.css', import.meta.url), 'utf8');

  // Line 2 ellipsis, fixed height on TV & desktop; 2-line wrap on phone.
  const tvKinds = tvCss.match(/\.tv[^\n]*\.kinds[^\n]*\{[^}]+\}/)?.[0] ?? '';
  assert.match(tvKinds, /white-space:\s*nowrap/);
  assert.match(tvKinds, /text-overflow:\s*ellipsis/);
  assert.match(tvKinds, /height:\s*\d+px/);
  assert.doesNotMatch(tvKinds, /\b(?:inset|gap|aspect-ratio)\s*:|\b(?:clamp|min)\(|:is\(|display:\s*grid/);

  const deskKinds = deskCss.match(/\.desk[^\n]*\.kinds[^\n]*\{[^}]+\}/)?.[0] ?? '';
  assert.match(deskKinds, /white-space:\s*nowrap/);
  assert.match(deskKinds, /text-overflow:\s*ellipsis/);
  assert.match(deskKinds, /height:\s*\d+px/);

  const phoneKinds = phoneCss.match(/\.phone\s+\.kinds[^\n]*\{[^}]+\}/)?.[0] ?? '';
  assert.match(phoneKinds, /-webkit-line-clamp:\s*2/);
  assert.match(phoneKinds, /overflow:\s*hidden/);

  // Card tick mark sizes (28px desktop/phone, 48px TV): an empty white ring, and a white disc with a black tick when chosen.
  const tickBase = moreCss.match(/^\.card-tick\s*\{[^}]+\}/m)?.[0] ?? '';
  assert.match(tickBase, /width:\s*28px/);
  assert.match(tickBase, /height:\s*28px/);
  assert.match(tickBase, /rgba\(0,\s*0,\s*0,\s*0\.55\)/);
  assert.match(tickBase, /border:\s*2px solid #fff/);
  assert.match(tickBase, /color:\s*#000/);
  assert.match(moreCss, /^\.card-tick \.icon\s*\{[^}]*visibility:\s*hidden/m);
  assert.match(moreCss, /\.card\.is-ticked\s+\.card-tick\s*\{[^}]*background:\s*#fff/);
  assert.match(moreCss, /\.card\.is-ticked\s+\.card-tick\s+\.icon\s*\{[^}]*visibility:\s*visible/);

  const tvTick = moreCss.match(/^\.tv\s+\.card-tick\s*\{[^}]+\}/m)?.[0] ?? '';
  assert.match(tvTick, /width:\s*48px/);
  assert.match(tvTick, /height:\s*48px/);
  assert.doesNotMatch(tvTick, /\b(?:inset|gap|aspect-ratio)\s*:|\b(?:clamp|min)\(|:is\(|display:\s*grid/);
});
