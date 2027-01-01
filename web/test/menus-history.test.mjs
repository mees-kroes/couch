// End-to-end tests against fake-service.mjs, also with an older service.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { clearSeenWhy, hasSeenWhy } from '../site/js/why.js';
import { shownTracker, visitId } from '../site/js/shown.js';
import { store } from '../site/js/store.js';
import { clearWatchedUndo } from '../site/js/watched.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 25) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3000, info = null) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for condition${info ? `: ${info()}` : ''}`);
}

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
  await import(`../site/js/main.js?p18=${seq++}`);
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');
const askButtons = (page) => page.screen.querySelector('.ask-buttons')?.querySelectorAll('button').map((b) => b.textContent) ?? [];

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.resetMutable();
  clearWatchedUndo();
  clearSeenWhy();
  shownTracker.reset({ clearStorage: true });
});

test('A. Fixed menu stands still on TV, desktop and phone; Home on Home goes to top; phone Pick button & profile History line', async () => {
  svc.state.hasLiveTv = true;
  const entries = deviceEntries('maple');

  // TV: fixed rail order, the face at the top, History at the foot, the rest in the middle, current lit up, Home on Home goes to top.
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);
  assert.deepEqual(tv.screen.querySelectorAll('.rail-word').map((n) => n.textContent), ['Nora', 'Home', 'Search', 'Pick for me', 'My list', 'Live TV', 'History']);
  assert.equal(tv.screen.querySelector('.rail-item.is-current').textContent, 'Home');
  assert.ok(tv.screen.querySelector('.rail-top').contains(tv.screen.querySelector('.rail-me')));
  assert.ok(tv.screen.querySelector('.rail-foot').contains(tv.screen.querySelector('.rail-history')));
  assert.equal(tv.screen.querySelector('.rail-middle').querySelectorAll('button').length, 5);

  // Move down several rows, then open rail and press Home -> returns straight to top row!
  tv.press('ArrowDown', 'ArrowDown', 'ArrowDown');
  assert.notEqual(focused(tv).closest('.row').dataset.row, 'continue');
  tv.press('ArrowLeft', 'Enter'); // opens rail on Home, pressing Enter goes to top
  assert.equal(focused(tv).closest('.row').dataset.row, 'continue');

  // Phone: always same 5 tabs (Home, Search, My list, Live TV, face), Pick button at top of Home, History on person page.
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => phone.screen.querySelectorAll('.row').length >= 4);
  assert.deepEqual(phone.screen.querySelectorAll('.tab').map((b) => b.textContent), ['Home', 'Search', 'My list', 'Live TV', 'Nora']);
  assert.equal(phone.screen.querySelector('.tab.is-current').textContent, 'Home');
  const pickBtn = phone.screen.querySelector('.phone-pick-top');
  assert.ok(pickBtn, 'round Pick for me button at the top of phone Home');
  pickBtn.click();
  await waitUntil(() => phone.screen.querySelector('.pick'));
  phone.screen.querySelector('.tab-me').click();
  await waitUntil(() => phone.screen.querySelector('.me-history'));
  assert.equal(phone.screen.querySelector('.me-history').textContent, 'History');
  phone.screen.querySelector('.me-history').click();
  await waitUntil(() => phone.screen.querySelector('.history'));

  // Without Live TV: phone has the 4 other tabs, TV/desktop rail hides Live TV.
  svc.state.hasLiveTv = false;
  const phoneNoLive = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phoneNoLive.screen.querySelectorAll('.row').length >= 4);
  assert.deepEqual(phoneNoLive.screen.querySelectorAll('.tab').map((b) => b.textContent), ['Home', 'Search', 'My list', 'Nora']);
});

test('B. No breathing or growing animations exist in CSS', () => {
  const loadingCss = readFileSync(new URL('../site/css/loading.css', import.meta.url), 'utf8');
  const moreCss = readFileSync(new URL('../site/css/more.css', import.meta.url), 'utf8');
  assert.ok(!/\b(breathe|rise)\b/.test(loadingCss), 'loading.css has no breathe or rise');
  assert.ok(!/@keyframes (breathe|rise)\b/.test(moreCss), 'more.css has no breathe or rise');
});

test('C. Unified context menu on cards, episodes, channels: right-click, 3-dots, TV 500ms hold, phone 500ms long press, Shift+F10, Menu key; browser menu stays outside', async (t) => {
  svc.state.hasLiveTv = true;
  const entries = deviceEntries('maple');

  // Desktop: right-click on card opens at pointer; outside card does NOT preventDefault!
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => desk.screen.querySelectorAll('.card-box').length >= 10);
  const contCard = desk.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'continue').querySelector('.card');
  const normalCard = desk.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'movies').querySelector('.card');

  let outsidePrevented = false;
  desk.screen.fire('contextmenu', { clientX: 50, clientY: 50, preventDefault() { outsidePrevented = true; } });
  assert.equal(outsidePrevented, false, 'browser menu stays outside cards/episodes/channels/lines');
  assert.equal(desk.screen.querySelector('.ask'), null);

  let cardPrevented = false;
  contCard.fire('contextmenu', { clientX: 240, clientY: 180, preventDefault() { cardPrevented = true; } });
  assert.equal(cardPrevented, true);
  assert.deepEqual(askButtons(desk), ['Resume', 'Episodes', 'Watched', 'Save', 'Remove from this row', 'Not for me']);
  desk.press('Escape');

  // Non-continue card has no "Remove from this row", opens with Shift+F10 and Menu key!
  normalCard.focus();
  desk.window.fire('keydown', { key: 'F10', shiftKey: true, target: normalCard });
  assert.deepEqual(askButtons(desk), ['Play', 'Watched', 'Save', 'Not for me']);
  desk.press('Escape');
  desk.window.fire('keydown', { key: 'ContextMenu', target: normalCard });
  assert.deepEqual(askButtons(desk), ['Play', 'Watched', 'Save', 'Not for me']);
  desk.press('Escape');

  // Desktop episodes: Play, Watched, Watched up to here via 3-dots!
  const deskTitle = await openApp('/?view=desktop&profile=maple-nora#/title/series-2002', { storedEntries: entries });
  await waitUntil(() => deskTitle.screen.querySelectorAll('.episode').length >= 3);
  const epBoxes = deskTitle.screen.querySelectorAll('.episode-box');
  assert.equal(epBoxes.length, 3);
  epBoxes[1].querySelector('.card-dots').click();
  assert.deepEqual(askButtons(deskTitle), ['Play', 'Watched', 'Watched up to here']);
  deskTitle.press('Escape');

  // TV: holding OK for 500ms opens our context menu on a card; Live TV channel menu has Watch + Keep at top / Remove.
  const tvHold = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => tvHold.screen.querySelectorAll('.row').length >= 4);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    tvHold.down('Enter');
    t.mock.timers.tick(500);
    assert.ok(tvHold.screen.querySelector('.ask.is-list'), 'holding OK 500ms opens context menu on TV');
    assert.deepEqual(askButtons(tvHold), ['Resume', 'Episodes', 'Watched', 'Save', 'Remove from this row', 'Not for me']);
    tvHold.up('Enter');
  } finally {
    t.mock.timers.reset();
  }

  const deskLive = await openApp('/?view=desktop&profile=maple-nora#/live', { storedEntries: entries });
  await waitUntil(() => deskLive.screen.querySelectorAll('.ch-card').length >= 2);
  const firstCh = deskLive.screen.querySelector('.ch-card');
  firstCh.fire('contextmenu', { clientX: 160, clientY: 220, preventDefault() {} });
  assert.deepEqual(askButtons(deskLive)[0], 'Watch');
  assert.equal(askButtons(deskLive).length, 2, 'channel menu has Watch + keep/remove from Your channels');
  deskLive.press('Escape');

  // Phone: 500ms long press opens bottom sheet menu and cancels if finger moves!
  const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => phone.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset).length >= 5);
  const pCard = phone.screen.querySelectorAll('.card').find((c) => 'id' in c.dataset);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    pCard.fire('pointerdown', { pointerType: 'touch', clientX: 100, clientY: 200 });
    pCard.fire('pointermove', { pointerType: 'touch', clientX: 120, clientY: 200 });
    t.mock.timers.tick(550);
    assert.equal(phone.screen.querySelector('.ask'), null, 'moving finger cancels long press');

    pCard.fire('pointerdown', { pointerType: 'touch', clientX: 100, clientY: 200 });
    t.mock.timers.tick(500);
    assert.ok(phone.screen.querySelector('.ask.is-list'), 'long press opens menu on phone');
    assert.ok(askButtons(phone).includes('Watched') && askButtons(phone).includes('Save'));
  } finally {
    t.mock.timers.reset();
  }

  // Letting go is a click in some browsers, and lands on whatever lies there by then: beside the menu, or on one of its buttons.
  const menu = () => phone.screen.querySelectorAll('.ask').find((n) => !n.classList.contains('is-leaving'));
  menu().click();
  assert.ok(menu(), 'the menu stays when the finger lets go');
  menu().fire('pointerdown', { pointerType: 'touch', clientX: 20, clientY: 20 });
  menu().click();
  await waitUntil(() => !menu());
});

test('D. Watched button, episode checks, PUT /api/watched/{id}, before-Undo, refusal rollback, and 404 hides button', async () => {
  const entries = deviceEntries('maple');

  // Title page for movie-2004 (initially watched=true in fake-service): Watched button sits beside Save, filled white!
  const page = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2004', { storedEntries: entries });
  await waitUntil(() => page.screen.querySelector('.btn-watched')?.classList.contains('is-watched-on'));
  assert.equal(page.screen.querySelector('.btn-watched').getAttribute('aria-pressed'), 'true');

  // Press Watched -> sends { watched: false }, button un-fills at once; pressing again sends `before` ({ watched: true })!
  page.screen.querySelector('.btn-watched').click();
  await waitUntil(() => svc.state.watchedPuts.length === 1);
  assert.deepEqual(svc.state.watchedPuts[0].body, { watched: false });
  assert.equal(page.screen.querySelector('.btn-watched').classList.contains('is-watched-on'), false);

  page.screen.querySelector('.btn-watched').click();
  await waitUntil(() => svc.state.watchedPuts.length === 2);
  assert.deepEqual(svc.state.watchedPuts[1].body, { watched: true });
  assert.equal(page.screen.querySelector('.btn-watched').classList.contains('is-watched-on'), true);

  // Series episode checks + Watched up to here + Undo as FIRST line of menu!
  const series = await openApp('/?view=desktop&profile=maple-nora#/title/series-2002', { storedEntries: entries });
  await waitUntil(() => series.screen.querySelectorAll('.episode').length === 3);
  assert.ok(series.screen.querySelectorAll('.episode')[0].querySelector('.ep-check'), 'S1 E1 initially watched');
  assert.equal(series.screen.querySelectorAll('.episode')[2].querySelector('.ep-check'), null, 'S1 E3 initially unwatched');

  // Mark "Watched up to here" on S1 E3 -> all 3 show checks immediately and sends { up_to: { season: 1, episode: 3 } }
  series.screen.querySelectorAll('.episode-box')[2].querySelector('.card-dots').click();
  series.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Watched up to here').click();
  await waitUntil(() => svc.state.watchedPuts.some((w) => w.body.up_to));
  const upToPut = svc.state.watchedPuts.find((w) => w.body.up_to);
  assert.deepEqual(upToPut.body, { up_to: { season: 1, episode: 3 } });
  assert.equal(series.screen.querySelectorAll('.ep-check').length, 3);

  // Now Undo is the FIRST line in the menu -> clicking it sends the exact `before` body and restores S1 E1 only!
  series.screen.querySelectorAll('.episode-box')[2].querySelector('.card-dots').click();
  assert.equal(askButtons(series)[0], 'Undo');
  series.screen.querySelector('.ask-buttons').querySelectorAll('button')[0].click();
  await waitUntil(() => svc.state.watchedPuts.length === 4);
  assert.deepEqual(svc.state.watchedPuts[3].body, { watched: false, restore_episodes: ['1/1'] });
  assert.equal(series.screen.querySelectorAll('.ep-check').length, 1);

  // Service refusal rolls back quietly!
  svc.state.refuseWatched = true;
  series.screen.querySelector('.btn-watched').click();
  await waitUntil(() => !series.screen.querySelector('.btn-watched').classList.contains('is-watched-on'));

  // Today's service (404 on /api/watched) hides the Watched button cleanly!
  svc.state.refuseWatched = false;
  svc.state.unsupportedWatched = true;
  series.screen.querySelector('.btn-watched').click();
  await waitUntil(() => !series.screen.querySelector('.btn-watched'));
});

test('E. History: months, quiet note, check dims + before-Undo restores, halfway movie Forget removes, TV nav & load-more', async () => {
  const entries = deviceEntries('maple');

  // TV History: loads first page (3 items across December & November), quiet note, up/down lines, right -> check.
  const tv = await openApp('/?view=tv&profile=maple-nora#/history', { storedEntries: entries });
  await waitUntil(() => tv.screen.querySelectorAll('.history-row').length >= 3);
  assert.match(tv.screen.querySelector('.history-note').textContent, /does not count/);
  assert.ok(tv.screen.querySelectorAll('.history-month').length >= 2, 'grouped under month headings');

  const rows = () => tv.screen.querySelectorAll('.history-row');
  assert.ok(rows()[0].querySelector('.history-check').classList.contains('is-checked'), 'watched movie starts checked');
  assert.equal(rows()[1].querySelector('.history-check').classList.contains('is-checked'), false, 'halfway movie starts empty');
  assert.match(rows()[2].querySelector('.history-meta').textContent, /7 episodes/, 'series shows episode count');

  // Press Right -> goes to check; Enter empties check and dims line (stays on page); Enter again restores via `before`!
  tv.press('ArrowRight');
  assert.ok(focused(tv).classList.contains('history-check'));
  tv.press('Enter');
  assert.ok(rows()[0].classList.contains('is-dimmed'), 'line stays dimmed until page is left');
  assert.equal(rows()[0].querySelector('.history-check').classList.contains('is-checked'), false);
  await waitUntil(() => svc.state.watchedPuts.length === 1);
  assert.deepEqual(svc.state.watchedPuts[0].body, { watched: false });

  tv.press('Enter');
  assert.equal(rows()[0].classList.contains('is-dimmed'), false, 'pressing again undims and restores');
  assert.ok(rows()[0].querySelector('.history-check').classList.contains('is-checked'));
  await waitUntil(() => svc.state.watchedPuts.length === 2);
  assert.deepEqual(svc.state.watchedPuts[1].body, { watched: true });

  // Moving down loads page 2 automatically (5 total items in fake-service)!
  tv.press('ArrowLeft', 'ArrowDown', 'ArrowDown');
  await waitUntil(() => tv.screen.querySelectorAll('.history-row').length === 5);

  // Desktop History: halfway movie context menu has "Take out", which removes the line immediately!
  const desk = await openApp('/?view=desktop&profile=maple-nora#/history', { storedEntries: entries });
  await waitUntil(() => desk.screen.querySelectorAll('.history-row').length >= 3);
  const halfwayRow = desk.screen.querySelectorAll('.history-row').find((r) => r.dataset.id === 'movie-2003');
  halfwayRow.querySelector('.card-dots').click();
  assert.ok(askButtons(desk).includes('Take out'), 'halfway movie menu includes Take out');
  desk.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Take out').click();
  assert.equal(desk.screen.querySelectorAll('.history-row').find((r) => r.dataset.id === 'movie-2003'), undefined, 'Forget takes it out immediately');

  // Empty history shows calm one-line message; 404 hides History from rail!
  const empty = await openApp('/?view=desktop&profile=maple-milo#/history', { storedEntries: entries });
  await waitUntil(() => empty.screen.querySelector('.history-empty'));
  assert.match(empty.screen.querySelector('.history-empty').textContent, /Nog niets gekeken|Nothing watched yet/);

  svc.state.unsupportedHistory = true;
  const oldSvc = await openApp('/?view=desktop&profile=maple-nora#/history', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => oldSvc.screen.querySelector('.rail') && !oldSvc.screen.querySelector('.rail-history'));
});

test('F. New Home rows, unknown key skipped, hero pick vs continue, place.is_new, and 4-row My list with out_on date', async () => {
  svc.state.homeBuilder = (profileId, payload, buildTitles) => {
    const titles = buildTitles(['series-2002', 'movie-2001', 'series-2005', 'movie-2004', 'movie-2007'], 'nl', true);
    titles['series-2002'].place = { season: 2, episode: 1, at: 0, is_new: true };
    return {
      ...payload,
      language: 'nl',
      hero: { id: 'movie-2001', from: 'pick' },
      rows: [
        { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
        { id: 'for_you', name: { key: 'for_you' }, titles: ['movie-2001', 'movie-2004'] },
        { id: 'series_to_start', name: { key: 'series_to_start' }, titles: ['series-2005'] },
        { id: 'because', name: { key: 'because_you_watched', values: { title: 'Salt and Cedar' } }, titles: ['movie-2007'] },
        { id: 'streaming', name: { key: 'streaming_in_country', values: { country: 'NL' } }, titles: ['movie-2004'] },
        { id: 'tonight', name: { key: 'movie_tonight' }, titles: ['movie-2001'] },
        { id: 'future_unknown', name: { key: 'future_unknown_key' }, titles: ['movie-2007'] },
      ],
      titles,
    };
  };

  // TV in Dutch (maple-milo): opens on hero-pick title with its buttons even though Continue watching exists; one down goes to rows!
  const tv = await openApp('/?view=tv&profile=maple-milo#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(
    () => tv.screen.querySelectorAll('.row').length >= 4 && tv.screen.getAttribute('lang') === 'nl',
    3000,
    () => `rows=${tv.screen.querySelectorAll('.row').length} lang=${tv.screen.getAttribute('lang')} html=${tv.screen.textContent.slice(0, 120)}`,
  );
  assert.ok(focused(tv).classList.contains('btn-main'), 'hero pick opens focused on its large-picture Play button');
  assert.equal(tv.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt'), 'The Lantern Maker');

  // One Down moves straight to Continue watching (`series-2002`), whose short line says "Nieuwe afleveringen"!
  tv.press('ArrowDown');
  assert.equal(focused(tv).dataset.id, 'series-2002');
  await waitUntil(() => /Nieuwe afleveringen/.test(tv.screen.querySelector('.stage-info').textContent));

  // Stepping down materializes the remaining rows so all 6 valid headings appear and unknown key is skipped.
  tv.press('ArrowDown', 'ArrowDown');
  const headings = tv.screen.querySelectorAll('.row').map((r) => r.querySelector('h2')?.textContent).filter(Boolean);
  assert.deepEqual(headings.slice(0, 6), [
    'Verder kijken',
    'Voor jou',
    'Een serie om in te duiken',
    'Omdat je Salt and Cedar keek',
    'Populair in Nederland',
    'Een film voor vanavond',
  ]);
  assert.ok(!headings.some((h) => !h), 'unknown row key skipped');
  assert.equal(tv.screen.querySelectorAll('.row').filter((r) => r.dataset.row === 'future_unknown').length, 0, 'unknown row key skipped');

  // Phone hero shows picked hero first!
  const phone = await openApp('/?view=phone&profile=maple-milo#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelectorAll('.slide').length >= 1 && phone.screen.getAttribute('lang') === 'nl');
  assert.equal(phone.screen.querySelector('.slide-open').getAttribute('aria-label'), 'The Lantern Maker');

  // My list (/api/saved) 4 rows: Begonnen (removable), Films, Series, Binnenkort (out_on date), page titled "Mijn lijst"!
  svc.state.savedBuilder = (profileId, lang, buildTitles) => {
    const titles = buildTitles(['series-2002', 'movie-2001', 'series-2005', 'movie-2007'], lang, true);
    titles['movie-2007'].out_on = '2026-06-15';
    return {
      rows: [
        { id: 'list_started', name: { key: 'list_started' }, titles: ['series-2002'] },
        { id: 'list_movies', name: { key: 'list_movies' }, titles: ['movie-2001'] },
        { id: 'list_series', name: { key: 'list_series' }, titles: ['series-2005'] },
        { id: 'list_soon', name: { key: 'list_soon' }, titles: ['movie-2007'] },
      ],
      titles,
    };
  };
  const deskList = await openApp('/?view=desktop&profile=maple-milo#/saved', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => deskList.screen.querySelectorAll('.row').length === 4 && deskList.screen.getAttribute('lang') === 'nl');
  assert.equal(deskList.screen.querySelector('.rail-saved').textContent, 'Mijn lijst');
  assert.deepEqual(deskList.screen.querySelectorAll('.row').map((r) => r.querySelector('h2').textContent), ['Begonnen', 'Films', 'Series', 'Binnenkort']);
  const soonCard = deskList.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'list_soon').querySelector('.card');
  assert.match(soonCard.querySelector('.card-soon').textContent, /15/);
  // Begonnen has "Haal uit deze rij" in its menu!
  deskList.screen.querySelectorAll('.row').find((r) => r.dataset.row === 'list_started').querySelector('.card-dots').click();
  assert.ok(askButtons(deskList).includes('Haal uit deze rij'));

  // hero: { id, from: 'continue' } opens as today on Continue watching, not on hero buttons.
  svc.state.homeBuilder = (profileId, payload, buildTitles) => ({
    ...payload,
    hero: { id: 'movie-2001', from: 'continue' },
    titles: buildTitles(['series-2002', 'movie-2001'], 'en', true),
    rows: [
      { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
      { id: 'for_you', name: { key: 'for_you' }, titles: ['movie-2001'] },
    ],
  });
  const tvCont = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tvCont.screen.querySelectorAll('.row').filter((r) => 'row' in r.dataset).length === 2);
  assert.equal(focused(tvCont).dataset.id, 'series-2002', 'hero.from=continue opens on first card of Continue watching');
});

test('TV: the big button you stand on is the one on the screen, also after the page was renewed underneath', async () => {
  const rows = (last) => (profileId, payload, buildTitles) => ({
    ...payload,
    hero: { id: 'series-2002', from: 'continue' },
    titles: buildTitles(['series-2002', 'movie-2001', 'movie-2003'], 'en', true),
    rows: [
      { id: 'continue', name: { key: 'continue_watching' }, titles: ['series-2002'] },
      { id: 'for_you', name: { key: 'for_you' }, titles: last },
    ],
  });
  const cardsOf = (page, id) => page.screen.querySelectorAll('.row').find((r) => r.dataset.row === id)?.querySelectorAll('.card').length;
  svc.state.homeBuilder = rows(['movie-2001']);
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => cardsOf(tv, 'for_you') === 1);

  // To another page and back: the kept page is drawn first, then the service answers with a longer row.
  tv.press('ArrowLeft', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter'); // My list
  await waitUntil(() => !cardsOf(tv, 'for_you'));
  svc.state.homeBuilder = rows(['movie-2003', 'movie-2001']);
  tv.press('ArrowLeft', 'ArrowUp', 'ArrowUp', 'ArrowUp', 'Enter'); // Home
  await waitUntil(() => cardsOf(tv, 'for_you') === 2);
  tv.press('ArrowUp');
  const shown = tv.screen.querySelector('.stage-actions').querySelectorAll('.btn-main');
  assert.equal(shown.length, 1, 'one big button');
  assert.ok(shown[0].classList.contains('is-focus'), 'the button on the screen is the one that is white');
});

test('G. Shown impressions: 1s visible, deduped once per day/person/title, 32-hex visit, 20s batch & leave flush, plus Play `from`', async (t) => {
  assert.match(visitId(), /^[0-9a-f]{32}$/, 'visit id is 32 lowercase hex');
  const entries = deviceEntries('maple');

  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4);

  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    // Move focus to a row and stay 900ms -> nothing queued yet; stay full 1000ms -> queued!
    tv.press('ArrowDown'); // Movies for you
    t.mock.timers.tick(900);
    assert.equal(svc.state.shownRequests.length, 0);
    t.mock.timers.tick(150);
    // Flush on 20s timer!
    t.mock.timers.tick(20000);
  } finally {
    t.mock.timers.reset();
  }
  await waitUntil(() => svc.state.shownRequests.length >= 1);
  const firstBatch = svc.state.shownRequests[0];
  assert.equal(firstBatch.profile, 'maple-nora');
  assert.match(firstBatch.body.visit, /^[0-9a-f]{32}$/);
  assert.ok(firstBatch.body.shown.length >= 1);
  const sentIds = firstBatch.body.shown.map((s) => s.id);
  assert.equal(new Set(sentIds).size, sentIds.length, 'each title sent at most once per day & person');

  // Playing from Continue watching sends `from: { row: 'continue_watching', at: 0 }` in POST /api/play/{id}!
  tv.press('ArrowUp', 'Enter');
  await waitUntil(() => svc.state.playStarts.some((p) => p.body.from));
  const playReq = svc.state.playStarts.find((p) => p.body.from);
  assert.deepEqual(playReq.body.from, { row: 'continue_watching', at: 0 });

  // Desktop IntersectionObserver (observeCards): visible for 1s records impression, leaving before 1s cancels it; Play on title sends `from: { row: 'title', at: 0 }`.
  shownTracker.reset({ clearStorage: true });
  svc.state.shownRequests.length = 0;
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => desk.screen.querySelectorAll('.card-box').length >= 10 && document.watcher);
  const cards = desk.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    document.watcher.fn([{ target: cards[0], isIntersecting: true, intersectionRatio: 1 }]);
    t.mock.timers.tick(500);
    document.watcher.fn([{ target: cards[0], isIntersecting: false, intersectionRatio: 0 }]);
    t.mock.timers.tick(600);
    assert.equal(svc.state.shownRequests.length, 0, 'leaving viewport before 1s does not count');
    document.watcher.fn([{ target: cards[1], isIntersecting: true, intersectionRatio: 1 }]);
    t.mock.timers.tick(1050);
    t.mock.timers.tick(20000);
  } finally {
    t.mock.timers.reset();
  }
  await waitUntil(() => svc.state.shownRequests.length >= 1);
  assert.equal(svc.state.shownRequests[0].body.shown[0].id, cards[1].dataset.id);

  const deskTitle = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: entries });
  await waitUntil(() => deskTitle.screen.querySelector('.btn-main'));
  deskTitle.screen.querySelector('.btn-main').click();
  await waitUntil(() => svc.state.playStarts.some((p) => p.body.from?.row === 'title'));
  assert.deepEqual(svc.state.playStarts.find((p) => p.body.from?.row === 'title').body.from, { row: 'title', at: 0 });

  // Leave flush sends pending items with keepalive + Authorization; 404 on /api/shown is silent (no away notice).
  shownTracker.reset({ clearStorage: true });
  const keepaliveCalls = [];
  const origFetch = globalThis.fetch;
  globalThis.fetch = (url, opts) => {
    if (String(url).includes('/api/shown')) keepaliveCalls.push({ url: String(url), keepalive: opts?.keepalive, auth: opts?.headers?.Authorization });
    return origFetch(url, opts);
  };
  try {
    const tvLeave = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
    await waitUntil(() => tvLeave.screen.querySelectorAll('.row').length >= 4);
    t.mock.timers.enable({ apis: ['setTimeout'] });
    try {
      tvLeave.press('ArrowDown');
      t.mock.timers.tick(1050);
    } finally {
      t.mock.timers.reset();
    }
    tvLeave.window.fire('pagehide');
    await waitUntil(() => keepaliveCalls.length >= 1);
    assert.equal(keepaliveCalls[0].keepalive, true, 'pagehide flushes with fetch keepalive');
    assert.match(keepaliveCalls[0].auth, /^Bearer /, 'keepalive fetch carries Authorization header');

    svc.state.unsupportedShown = true;
    shownTracker.reset({ clearStorage: true });
    t.mock.timers.enable({ apis: ['setTimeout'] });
    try {
      shownTracker.observeTv('maple-nora', [{ row: 'for_you', at: 0, id: 'movie-2009' }]);
      t.mock.timers.tick(1050);
    } finally {
      t.mock.timers.reset();
    }
    await shownTracker.flush({ keepalive: false });
    await waitMs(40);
    assert.equal(tvLeave.screen.querySelector('.away'), null, '404 on /api/shown shows no error');
  } finally {
    globalThis.fetch = origFetch;
  }
});

test('H. #/why renders robustly, stays out of menus, and unlocks "Why is this here?" in our context menu jumping to that title', async () => {
  const entries = deviceEntries('maple');

  // Before opening #/why: "Why is this here?" is NOT in any menu or context menu!
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => desk.screen.querySelectorAll('.card-box').length >= 10);
  assert.ok(!desk.screen.querySelector('.rail').textContent.includes('Why is this here?'));
  desk.screen.querySelector('.card-dots').click();
  assert.ok(!askButtons(desk).includes('Why is this here?'));
  desk.press('Escape');
  assert.equal(hasSeenWhy(), false);

  // Open #/why directly (with an unexpected extra top-level field to test robustness).
  svc.state.whyBuilder = (profileId, buildTitles) => ({
    profile: profileId,
    counts: [{ id: 'movie-2004', weight: 1.0 }],
    not_counted: [{ id: 'movie-2003', reason: 'halfway' }],
    rows: [
      {
        id: 'for_you',
        name: { key: 'for_you' },
        titles: [{ id: 'movie-2001', score: 0.91, parts: { genre: 0.6, rating: 0.31 }, seeds: ['movie-2004'], extra_note: 'boosted' }],
        left_out: [{ id: 'movie-2009', reason: 'seen' }],
      },
    ],
    mystery_block: { ok: true, count: 42 },
    titles: buildTitles(['movie-2001', 'movie-2003', 'movie-2004', 'movie-2009'], 'en', false),
  });
  const whyPage = await openApp('/?view=desktop&profile=maple-nora#/why', { storedEntries: entries });
  await waitUntil(() => whyPage.screen.querySelector('.why-table'));
  assert.equal(hasSeenWhy(), true);
  assert.match(whyPage.screen.textContent, /The Lantern Maker/);
  assert.match(whyPage.screen.textContent, /0\.91/);
  assert.match(whyPage.screen.textContent, /already_seen|seen/);
  assert.match(whyPage.screen.textContent, /mystery_block/);

  // Now opening our context menu on a card includes "Why is this here?", which jumps to #/why/<id> and highlights it!
  const deskAfter = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: [...whyPage.stored.entries()] });
  await waitUntil(() => deskAfter.screen.querySelectorAll('.card-box').length >= 10);
  const lanternBox = deskAfter.screen.querySelectorAll('.card-box').find((b) => b.querySelector('.card')?.dataset.id === 'movie-2001');
  lanternBox.querySelector('.card-dots').click();
  assert.ok(askButtons(deskAfter).includes('Why is this here?'));
  deskAfter.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Why is this here?').click();
  await waitUntil(() => deskAfter.screen.querySelector('.is-why-target'));
  assert.equal(deskAfter.screen.querySelector('.is-why-target').dataset.why, 'movie-2001');
});
