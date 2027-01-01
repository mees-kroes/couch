// Tests for the TV/desktop/phone Search page (find26 + OS keyboard field):
// 1. Pure SearchFocus (focus.js): every direction, nearest vertical left/wall entry, Up from word-0 -> field, wall scrolling, empty wall, rail, snapshot/restore.
// 2. TV with fake service (can: 'find'): typing "marv" keeps old cards, ignores late older answers, 2 rows + translated words.
// 3. TV polling (is_complete: false) at 400, 800, 1600, 2500 ms with mock timers; cards never move; remote stays put; typing from wall cancels.
// 4. TV picking a word, Back to text, Back out, typing/deleting after word, diary privacy (search.word kind only).
// 5. TV film -> Back: instant recall from memory, same card & wallY before network responds, quiet merge adds behind.
// 6. Older service without "find": same look & movement, asks without quick/word, debounces, keeps old results while waiting.
// 7. Nothing found on TV: heading on right, Done stays on field, words still on left as way out.
// 8. TV Done jumps to first result as soon as ready; real keys (type) work from anywhere on the page.
// 9. Laptop & phone: words bar (44px+), multiple named rows, picking word fills input, typing lets go, film -> Back keeps scroll.
// 10. Demo (?demo=1): genres and invented maker ("Sunbeam") words work without a service.
// 11. Chromium 56 TV CSS safety & 44px+ laptop/phone word buttons.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { resetBridge } from '../site/js/bridge.js';
import { diary } from '../site/js/diary.js';
import { ScreenFocus, SearchFocus } from '../site/js/focus.js';
import { resetLanguages } from '../site/js/language.js';
import { mergeSearchRows, mergeSearchWords } from '../site/js/library.js';
import { resetServiceSource } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { resetVoice } from '../site/js/voice.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const flushMicro = async (turns = 12) => {
  for (let i = 0; i < turns; i++) await Promise.resolve();
};
const waitMs = (ms = 15) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeout = 3000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error('timed out waiting for condition');
}

function makeDeferred() {
  let resolve;
  const promise = new Promise((r) => { resolve = r; });
  return { promise, resolve };
}

let svc;
let seq = 0;

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

async function openApp(path, { storedEntries = [], demo = false } = {}) {
  const page = install({ url: `${svc.origin}${path}` });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?find26=${seq++}`);
  if (!demo) await waitUntil(() => page.screen.querySelector('.tv, .phone, .desk'));
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');
const setSearchText = (page, text) => {
  const input = page.screen.querySelector('.tv-field-input');
  input.value = text;
  input.fire('input');
};

// Pure SearchFocus fixture matching exact 1920x1080 TV search geometry (field + words on left, 3-col wall on right).
function makeSearchGrid({ withMic = true, words = 4, wallSections = [5, 4] } = {}) {
  const left = [
    withMic
      ? { id: 'head', length: 2, x: (c) => (c === 0 ? 30 : 354), y: 30 }
      : { id: 'head', length: 1, x: () => 317, y: 30 },
  ];
  for (let w = 0; w < words; w++) {
    left.push({ id: `word-${w}`, length: 1, x: () => 317, y: 80 + w * 60 + 30 });
  }
  const wall = [];
  let y = 0;
  wallSections.forEach((count, si) => {
    const lines = Math.ceil(count / 3);
    for (let li = 0; li < lines; li++) {
      const n = li === lines - 1 ? (count - li * 3) : 3;
      const top = y + 76 + li * 199;
      wall.push({
        id: `s${si}-${li}`,
        length: n,
        top,
        headTop: li === 0 ? y : top,
        bottom: top + 171,
      });
    }
    if (lines > 0) y += 76 + lines * 171 + (lines - 1) * 28 + 44;
  });
  return new SearchFocus({ left, wall, viewH: 992, startRow: 0, startCol: withMic ? 1 : 0 });
}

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

test('1. Pure SearchFocus: every direction, nearest left/wall entry, Up from word-0 -> field, wall scrolling, empty wall, rail, snapshot', () => {
  const sf = makeSearchGrid({ withMic: true, words: 4, wallSections: [12, 4] });
  const screen = new ScreenFocus(sf, { rail: ['me', 'home', 'search', 'saved'], current: 'search' });

  // Starts on field (head, col 1 with mic)
  assert.equal(sf.zone.id, 'head');
  assert.equal(sf.col, 1);
  assert.equal(screen.move('up'), false);

  // Left from field -> mic (col 0), Left from mic -> opens rail on 'search', Right closes back to mic
  assert.equal(screen.move('left'), true);
  assert.equal(sf.zone.id, 'head');
  assert.equal(sf.col, 0);
  assert.equal(screen.move('left'), true);
  assert.equal(screen.open, true);
  assert.equal(screen.rail[screen.at], 'search');
  assert.equal(screen.move('right'), true);
  assert.equal(screen.open, false);
  assert.equal(sf.zone.id, 'head');
  assert.equal(sf.col, 0);

  // Down from mic -> word-0; Up from word-0 -> field (col 1, nearest to word center 317)!
  assert.equal(sf.move('down'), true);
  assert.equal(sf.zone.id, 'word-0');
  assert.equal(sf.move('up'), true);
  assert.equal(sf.zone.id, 'head');
  assert.equal(sf.col, 1, 'Up from first word always lands on field, not mic');

  // Down from field walks word-0 -> word-1 -> word-2 -> word-3 -> stops
  for (let w = 0; w < 4; w++) {
    assert.equal(sf.move('down'), true);
    assert.equal(sf.zone.id, `word-${w}`);
  }
  assert.equal(sf.move('down'), false);

  // Right from word-3 (y=290) enters wall col 0 at nearest vertical line (s0-1, center 360.5)
  assert.equal(sf.move('right'), true);
  assert.equal(sf.side, 'wall');
  assert.equal(sf.zone.id, 's0-1');
  assert.equal(sf.col, 0);

  // Walk inside the wall: right -> right -> right (stays at col 2)
  assert.equal(sf.move('right'), true);
  assert.equal(sf.col, 1);
  assert.equal(sf.move('right'), true);
  assert.equal(sf.col, 2);
  assert.equal(sf.move('right'), false);

  // Walk up to s0-0 -> up at first line stays
  assert.equal(sf.move('up'), true);
  assert.equal(sf.zone.id, 's0-0');
  assert.equal(sf.move('up'), false);

  // Left from wall col 0 at s0-0 (center 161.5) goes to nearest row on left (word-1 at y=170)!
  sf.gotoWall(0, 0);
  assert.equal(sf.move('left'), true);
  assert.equal(sf.side, 'left');
  assert.equal(sf.zone.id, 'word-1');
  assert.equal(sf.col, 0);

  // Walk down past viewport -> wallY scrolls so line is whole in view, including section 1 heading!
  sf.gotoWall(0, 0);
  assert.equal(sf.wallY, 0);
  assert.equal(sf.move('down'), true); // s0-1
  assert.equal(sf.move('down'), true); // s0-2
  assert.equal(sf.move('down'), true); // s0-3
  assert.equal(sf.move('down'), true); // s1-0 (first line of section 1!)
  assert.equal(sf.zone.id, 's1-0');
  assert.ok(sf.wallY > 0, 'wall scrolled down');
  assert.ok(sf.zone.headTop >= sf.wallY, 'section heading is in view');
  assert.ok(sf.zone.bottom <= sf.wallY + sf.viewH, 'line bottom is in view');

  // Down to partial last line (1 card in s1-1): col clamps to 0, right stays, down stays
  assert.equal(sf.move('down'), true);
  assert.equal(sf.zone.id, 's1-1');
  assert.equal(sf.col, 0);
  assert.equal(sf.move('right'), false);
  assert.equal(sf.move('down'), false);

  // Left from col 0 on lower wall line goes to nearest row on left (word-3, lowest left row)!
  assert.equal(sf.move('left'), true);
  assert.equal(sf.side, 'left');
  assert.equal(sf.zone.id, 'word-3');
  assert.equal(sf.col, 0);

  // Back from wall returns to leftRow/leftCol (where we came from, e.g. word-2)
  sf.gotoLeft(3, 0); // word-2
  assert.equal(sf.move('right'), true);
  assert.equal(sf.side, 'wall');
  assert.equal(screen.back(), 'left');
  assert.equal(sf.side, 'left');
  assert.equal(sf.zone.id, 'word-2');
  assert.equal(sf.col, 0);

  // Back from left returns 'leave'
  assert.equal(screen.back(), 'leave');

  // Back closes rail first when rail is open
  screen.move('left'); // opens rail from word-2
  assert.equal(screen.open, true);
  assert.equal(screen.back(), 'rail');
  assert.equal(screen.open, false);

  // Left from wall when there are NO words lands on field (rightmost col of head row, not mic)!
  const noWords = makeSearchGrid({ withMic: true, words: 0, wallSections: [6] });
  noWords.gotoWall(0, 0);
  assert.equal(noWords.move('left'), true);
  assert.equal(noWords.side, 'left');
  assert.equal(noWords.zone.id, 'head');
  assert.equal(noWords.col, 1, 'lands on field rather than mic');

  // Snapshot survives JSON roundtrip with exact side, wallRow, wallCol, wallY, and left position
  sf.gotoLeft(0, 1); // field
  sf.gotoWall(4, 2);
  const snap = JSON.parse(JSON.stringify(sf.snapshot()));
  const sf2 = makeSearchGrid({ withMic: true, words: 4, wallSections: [12, 4] });
  sf2.restore(snap);
  assert.equal(sf2.side, 'wall');
  assert.equal(sf2.wallRow, 4);
  assert.equal(sf2.wallCol, 2);
  assert.equal(sf2.wallY, sf.wallY);
  assert.equal(sf2.back(), 'left');
  assert.equal(sf2.zone.id, 'head');
  assert.equal(sf2.col, 1);

  // Empty wall: Right from field stays on left; no mic -> Up from head stays
  const empty = makeSearchGrid({ withMic: false, words: 0, wallSections: [] });
  assert.equal(empty.zone.id, 'head');
  assert.equal(empty.col, 0);
  assert.equal(empty.move('up'), false);
  assert.equal(empty.move('right'), false);
  assert.equal(empty.side, 'left');

  // Pure merge helpers never reorder existing items or words
  const r1 = [{ id: 'word-m', name: 'Marvel', items: [{ id: 'a' }, { id: 'b' }] }];
  const r2 = [{ id: 'word-m', name: 'Marvel', items: [{ id: 'c' }, { id: 'a' }, { id: 'd' }] }, { id: 'results', name: 'Results', items: [{ id: 'e' }] }];
  const merged = mergeSearchRows(r1, r2);
  assert.deepEqual(merged.map((r) => [r.id, r.items.map((t) => t.id)]), [['word-m', ['a', 'b', 'c', 'd']], ['results', ['e']]]);
  assert.deepEqual(mergeSearchWords([{ id: 'w1', label: 'A' }], [{ id: 'w2', label: 'B' }, { id: 'w1', label: 'A' }]).map((w) => w.id), ['w1', 'w2']);
});

test('2. TV typing "marv": quick=1 at every letter without pause, old cards stay, late older answer ignored, 2 rows + translated genre words', async () => {
  const gates = new Map();
  svc.state.searchBuilder = async ({ q, quick, buildTitlesMap, lang }) => {
    if (!q) return null;
    assert.equal(quick, true, 'find-capable service gets quick=1');
    const gate = gates.get(q);
    if (gate) await gate.promise;
    if (q === 'ma') {
      return {
        is_complete: true,
        words: [{ id: 'maker-old', name: 'OldMaker' }],
        rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2004'] }],
        genres: [],
        titles: buildTitlesMap(['movie-2004'], lang, false),
      };
    }
    if (q === 'mar') {
      return {
        is_complete: true,
        words: [{ id: 'maker-marvel', name: 'Marvel' }],
        rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2001'] }],
        genres: [],
        titles: buildTitlesMap(['movie-2001'], lang, false),
      };
    }
    if (q === 'marv') {
      return {
        is_complete: true,
        words: [
          { id: 'maker-marvel', name: 'Marvel' },
          { id: 'genre-comedy', genre: 'comedy' },
        ],
        rows: [
          { id: 'word-maker-marvel', name: { key: 'search_word', words: [{ id: 'maker-marvel', name: 'Marvel' }, { id: 'genre-comedy', genre: 'comedy' }] }, titles: ['movie-2001', 'series-2002'] },
          { id: 'results', name: { key: 'search_results' }, titles: ['movie-2003'] },
        ],
        genres: [],
        titles: buildTitlesMap(['movie-2001', 'series-2002', 'movie-2003'], lang, false),
      };
    }
    return { is_complete: true, words: [], rows: [], genres: [], titles: {} };
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  // Pure black: no .below, no .stage, no .keys-line; TV field open; Popular now on the right
  assert.equal(page.screen.querySelector('.below'), null);
  assert.equal(page.screen.querySelector('.stage'), null);
  assert.equal(page.screen.querySelectorAll('.keys-line').length, 0);
  assert.ok(page.screen.querySelector('.tv-field').classList.contains('is-open'), 'field opens at once when no voice');
  assert.equal(page.screen.querySelector('.search-window').querySelector('h2').textContent, 'Popular now');

  // Gate 'ma' so it stays slow; let 'mar' resolve; gate 'marv' to verify 'mar' cards stay visible while 'marv' loads!
  gates.set('ma', makeDeferred());
  gates.set('marv', makeDeferred());

  setSearchText(page, 'm');
  assert.equal(svc.state.requests.filter((r) => r.path === '/api/search' && r.query.q).length, 0);

  setSearchText(page, 'ma'); // 'ma' fires immediately (no debounce)
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/search' && r.query.q === 'ma' && r.query.quick === '1'));
  // Popular now cards STAY while 'ma' is in flight!
  assert.ok(page.screen.querySelector('.search-window').querySelectorAll('.card').length >= 4, 'old cards stay while fetching');

  setSearchText(page, 'mar'); // 'mar' fires immediately and completes
  await waitUntil(() => page.screen.querySelector('.search-window').querySelectorAll('.card').map((c) => c.dataset.id).join(',') === 'movie-2001');

  setSearchText(page, 'marv'); // 'marv' fires immediately while gated
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/search' && r.query.q === 'marv' && r.query.quick === '1'));
  // While 'marv' is loading, 'mar' cards MUST still be on screen (never wiped!)
  assert.deepEqual(page.screen.querySelector('.search-window').querySelectorAll('.card').map((c) => c.dataset.id), ['movie-2001']);

  // Late older 'ma' response resolves NOW -> must be ignored!
  gates.get('ma').resolve();
  await waitMs(30);
  assert.deepEqual(page.screen.querySelector('.search-window').querySelectorAll('.card').map((c) => c.dataset.id), ['movie-2001']);

  // Now 'marv' resolves -> 2 rows + translated words appear, remote stayed on field and keyboard stayed open!
  gates.get('marv').resolve();
  await waitUntil(() => page.screen.querySelector('.search-window').querySelectorAll('.row').length === 2);

  const headings = page.screen.querySelector('.search-window').querySelectorAll('h2').map((h) => h.textContent);
  assert.deepEqual(headings, ['Marvel, Comedy', 'Results for “marv”']);
  assert.deepEqual(page.screen.querySelectorAll('.search-word').map((w) => w.textContent), ['Marvel', 'Comedy']);
  assert.equal(focused(page), page.screen.querySelector('.tv-field'), 'remote never moved by itself');
  assert.equal(document.activeElement, page.screen.querySelector('.tv-field-input'), 'browser focus stays in input while typing');
});

test('3. TV polling when is_complete is false (400, 800, 1600, 2500 ms): cards append behind without moving, remote stays put, stops after 4 retries', async (t) => {
  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  let hits = 0;
  const payloads = [
    { is_complete: false, titles: ['movie-2001', 'series-2002'], words: [{ id: 'maker-marvel', name: 'Marvel' }] },
    { is_complete: false, titles: ['movie-2004', 'movie-2001', 'series-2002', 'movie-2003'], words: [{ id: 'maker-marvel', name: 'Marvel' }, { id: 'genre-comedy', genre: 'comedy' }] },
    { is_complete: false, titles: ['movie-2001', 'series-2002', 'movie-2004', 'movie-2003', 'series-2005'], words: [{ id: 'maker-marvel', name: 'Marvel' }] },
    { is_complete: false, titles: ['movie-2001', 'series-2002', 'movie-2004', 'movie-2003', 'series-2005', 'series-2006'], words: [] },
    { is_complete: false, titles: ['movie-2001', 'series-2002', 'movie-2004', 'movie-2003', 'series-2005', 'series-2006', 'movie-2007'], words: [] },
    { is_complete: false, titles: ['movie-2008'], words: [] }, // must never be fetched!
  ];
  svc.state.searchBuilder = ({ q, buildTitlesMap, lang }) => {
    if (q !== 'marv') return null;
    const turn = payloads[Math.min(hits++, payloads.length - 1)];
    return {
      is_complete: turn.is_complete,
      words: turn.words,
      rows: [{ id: 'results', name: { key: 'search_results' }, titles: turn.titles }],
      genres: [],
      titles: buildTitlesMap(turn.titles, lang, false),
    };
  };

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1700000000000 });
  try {
    setSearchText(page, 'marv');
    for (let i = 0; i < 60 && hits < 1; i++) await waitMs(10);
    for (let i = 0; i < 60 && page.screen.querySelector('.search-window').querySelectorAll('.card').length !== 2; i++) await waitMs(10);

    // Move remote onto the 2nd card (series-2002) and keep a reference to its DOM node!
    page.press('ArrowRight', 'ArrowRight');
    const chosenNode = focused(page);
    assert.equal(chosenNode.dataset.id, 'series-2002');

    // Poll 1 at 400ms (not at 399ms)
    t.mock.timers.tick(399);
    await flushMicro();
    assert.equal(hits, 1, 'no poll before 400ms');
    t.mock.timers.tick(1);
    for (let i = 0; i < 60 && page.screen.querySelector('.search-window').querySelectorAll('.card').length < 4; i++) await waitMs(10);
    assert.equal(hits, 2);
    // Existing cards kept their exact order & DOM identity; new cards added behind!
    assert.deepEqual(
      page.screen.querySelector('.search-window').querySelectorAll('.card').map((c) => c.dataset.id),
      ['movie-2001', 'series-2002', 'movie-2004', 'movie-2003'],
    );
    assert.equal(focused(page), chosenNode, 'same DOM node stays focused and did not move');

    // Poll 2 at +800ms
    t.mock.timers.tick(799);
    await flushMicro();
    assert.equal(hits, 2);
    t.mock.timers.tick(1);
    for (let i = 0; i < 60 && page.screen.querySelector('.search-window').querySelectorAll('.card').length < 5; i++) await waitMs(10);
    assert.equal(hits, 3);
    assert.equal(focused(page), chosenNode);

    // Poll 3 at +1600ms
    t.mock.timers.tick(1599);
    await flushMicro();
    assert.equal(hits, 3);
    t.mock.timers.tick(1);
    for (let i = 0; i < 60 && page.screen.querySelector('.search-window').querySelectorAll('.card').length < 6; i++) await waitMs(10);
    assert.equal(hits, 4);

    // Poll 4 at +2500ms
    t.mock.timers.tick(2499);
    await flushMicro();
    assert.equal(hits, 4);
    t.mock.timers.tick(1);
    for (let i = 0; i < 60 && page.screen.querySelector('.search-window').querySelectorAll('.card').length < 7; i++) await waitMs(10);
    assert.equal(hits, 5);

    // Stops after 4 follow-up polls!
    t.mock.timers.tick(10000);
    await flushMicro();
    assert.equal(hits, 5, 'stops polling after 400, 800, 1600, 2500 ms');
    assert.equal(focused(page), chosenNode, 'remote never moved during all polls');

    // Typing a new letter cancels pending poll for the previous query!
    let cancelHits = 0;
    svc.state.searchBuilder = ({ q, buildTitlesMap, lang }) => {
      if (q === 'marve') {
        cancelHits += 1;
        return {
          is_complete: false,
          words: [],
          rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2001'] }],
          genres: [],
          titles: buildTitlesMap(['movie-2001'], lang, false),
        };
      }
      if (q === 'marvel') {
        return {
          is_complete: true,
          words: [],
          rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2004'] }],
          genres: [],
          titles: buildTitlesMap(['movie-2004'], lang, false),
        };
      }
      return null;
    };
    page.press('e'); // real key from the wall -> "marve" -> is_complete: false schedules 400ms poll
    assert.equal(page.screen.querySelector('.tv-field-input').value, 'marve');
    for (let i = 0; i < 60 && cancelHits < 1; i++) await waitMs(10);
    t.mock.timers.tick(200);
    page.press('l'); // "marvel" cancels "marve"'s pending poll!
    assert.equal(page.screen.querySelector('.tv-field-input').value, 'marvel');
    for (let i = 0; i < 60 && !page.screen.querySelector('.search-window').querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2004'); i++) await waitMs(10);
    t.mock.timers.tick(5000);
    await flushMicro();
    assert.equal(cancelHits, 1, 'typing cancels pending poll for previous query');
  } finally {
    t.mock.timers.reset();
  }
});

test('4. TV picking a word, Back to text, Back out, typing/deleting after word, diary logs search.word kind only', async () => {
  svc.state.searchBuilder = ({ q, word, buildTitlesMap, lang }) => {
    if (word === 'maker-marvel') {
      return {
        is_complete: true,
        words: [],
        rows: [{ id: 'word-maker-marvel', name: { key: 'search_word', words: [{ id: 'maker-marvel', name: 'Marvel' }] }, titles: ['movie-2001', 'movie-2004'] }],
        genres: [],
        titles: buildTitlesMap(['movie-2001', 'movie-2004'], lang, false),
      };
    }
    if (q === 'marv') {
      return {
        is_complete: true,
        words: [{ id: 'maker-marvel', name: 'Marvel' }],
        rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['series-2002'] }],
        genres: [],
        titles: buildTitlesMap(['series-2002'], lang, false),
      };
    }
    return null;
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelector('.rail'));
  // Open Search via menu rail
  page.press('ArrowLeft', 'ArrowDown', 'Enter');
  await waitUntil(() => page.screen.querySelector('.search-menu') && page.screen.querySelectorAll('.search-word').length === 4);

  // Type "marv"
  setSearchText(page, 'marv');
  await waitUntil(() => page.screen.querySelectorAll('.search-word').map((w) => w.textContent).join(',') === 'Marvel');

  // Move down from field (row 0) -> word 'Marvel' (row 1)
  page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Marvel');

  // Press OK on word -> stands in field, requests word=maker-marvel&quick=1, lands on first card!
  page.press('Enter');
  await waitUntil(() => focused(page)?.classList.contains('card') && focused(page).dataset.id === 'movie-2001');
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'Marvel');
  assert.ok(svc.state.requests.some((r) => r.path === '/api/search' && r.query.word === 'maker-marvel' && r.query.quick === '1'));

  // Diary privacy: search.word records ONLY kind ('maker'), NEVER "Marvel" or "marv"!
  const entries = diary.entries();
  const dumped = JSON.stringify(entries);
  assert.equal(dumped.includes('Marvel'), false, 'picked word name never enters diary');
  assert.equal(dumped.includes('marv'), false, 'typed text never enters diary');
  const wordSteps = entries.filter((e) => e.kind === 'step' && e.what === 'search.word');
  assert.deepEqual(wordSteps.map((e) => e.id), ['maker']);

  // Back from wall -> goes to left; Back on left with picked word -> back to "marv" with its results!
  page.press('Escape');
  assert.ok(!focused(page).classList.contains('card'));
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'Marvel');
  page.press('Escape');
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'marv');
  assert.deepEqual(page.screen.querySelector('.search-window').querySelectorAll('.card').map((c) => c.dataset.id), ['series-2002']);
  assert.equal(focused(page).textContent, 'Marvel');

  // Pick word again -> Back to left -> Backspace removes whole word!
  page.press('Enter');
  await waitUntil(() => focused(page)?.dataset.id === 'movie-2001');
  page.press('Escape');
  page.press('Backspace');
  assert.equal(page.screen.querySelector('.tv-field-input').value, '');
  assert.equal(page.screen.querySelector('.search-window').querySelector('h2').textContent, 'Popular now');

  // Type "marv" -> pick word -> Back to left -> typing a letter starts brand new text!
  setSearchText(page, 'marv');
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 1);
  page.press('ArrowDown', 'Enter');
  await waitUntil(() => focused(page)?.dataset.id === 'movie-2001');
  page.press('Escape');
  page.press('x');
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'x');

  // Back leaves Search back to Home!
  page.press('Escape');
  await waitUntil(() => !page.screen.querySelector('.search-menu'));
});

test('5. TV film and Back: same card and wall height at once from memory with zero waiting, quiet refresh appends behind', async () => {
  let refreshGate = null;
  let extraCard = false;
  let chosenId = null;
  svc.state.searchBuilder = async ({ q, buildTitlesMap, lang, allIds }) => {
    if (q !== 'space') return null;
    if (refreshGate) await refreshGate.promise;
    const base = allIds.slice(0, 15);
    chosenId = base[14];
    const list = extraCard ? [...base, allIds[15]] : base;
    return {
      is_complete: true,
      words: [],
      rows: [{ id: 'results', name: { key: 'search_results' }, titles: list }],
      genres: [],
      titles: buildTitlesMap(list, lang, false),
    };
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  setSearchText(page, 'space');
  await waitUntil(() => page.screen.querySelector('.search-window').querySelectorAll('.card').length === 15);

  // Move into wall and walk down to row 4, col 2 (15th card, which scrolls the wall!)
  page.press('ArrowRight');
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowRight', 'ArrowRight');
  assert.equal(focused(page).dataset.id, chosenId);
  const wallTransformBefore = page.screen.querySelector('.search-wall').style.transform;
  assert.notEqual(wallTransformBefore, 'translate3d(0,0,0)', 'wall scrolled down for line 4');

  // Open the film -> block quiet refresh -> press Back!
  page.press('Enter');
  await waitUntil(() => page.screen.querySelector('.btn-main'));

  refreshGate = makeDeferred();
  extraCard = true;
  page.press('Escape');

  // IMMEDIATELY (synchronous, before network responds!) same cards, same card focused, same wall height, keyboard stays closed!
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'space');
  assert.equal(page.screen.querySelector('.tv-field').classList.contains('is-open'), false, 'coming back does not open keyboard');
  assert.equal(page.screen.querySelector('.search-window').querySelectorAll('.card').length, 15, 'all 15 cards immediately from memory');
  assert.equal(focused(page).dataset.id, chosenId, 'exact same card under remote at once');
  assert.equal(page.screen.querySelector('.search-wall').style.transform, wallTransformBefore, 'exact same wall height at once');

  // Release quiet refresh -> 16th card appends quietly behind without moving focus or wall!
  refreshGate.resolve();
  await waitUntil(() => page.screen.querySelector('.search-window').querySelectorAll('.card').length === 16);
  assert.equal(focused(page).dataset.id, chosenId);
  assert.equal(page.screen.querySelector('.search-wall').style.transform, wallTransformBefore);
});

test('6. Older service without "find": same TV layout & movement, debounces without quick=1, genre words ask genre=', async (t) => {
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'elsewhere']; // NO 'find'

  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1700000000000 });
  try {
    svc.state.requests.length = 0;
    setSearchText(page, 'la');
    await flushMicro();
    assert.equal(svc.state.requests.filter((r) => r.path === '/api/search' && r.query.q).length, 0, 'debounced without find');
    t.mock.timers.tick(200);
    for (let i = 0; i < 60 && !svc.state.requests.some((r) => r.path === '/api/search' && r.query.q === 'la'); i++) await waitMs(10);
    const req = svc.state.requests.find((r) => r.path === '/api/search' && r.query.q === 'la');
    assert.equal(req.query.quick, undefined, 'no quick=1 without find');
    for (let i = 0; i < 60 && !page.screen.querySelector('.search-window').querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'); i++) await waitMs(10);

    // Clear back to browse and pick a genre word -> sends genre= (not word=)
    setSearchText(page, '');
    assert.equal(page.screen.querySelectorAll('.search-word').length, 4);
    page.press('ArrowDown', 'Enter');
    for (let i = 0; i < 60 && !svc.state.requests.some((r) => r.path === '/api/search' && r.query.genre === 'sci-fi'); i++) await waitMs(10);
    const gReq = svc.state.requests.find((r) => r.path === '/api/search' && r.query.genre === 'sci-fi');
    assert.ok(gReq, 'older service receives genre=');
    assert.equal(gReq.query.word, undefined);
    assert.equal(gReq.query.quick, undefined);
  } finally {
    t.mock.timers.reset();
  }
});

test('7. TV nothing found: shows nothing-found heading on right while keeping words on left as the way out', async () => {
  svc.state.searchBuilder = ({ q, word, buildTitlesMap, lang }) => {
    if (q === 'zzzz') {
      return {
        is_complete: true,
        words: [{ id: 'genre-crime', genre: 'crime' }],
        rows: [],
        genres: [],
        titles: {},
      };
    }
    if (word === 'genre-crime') {
      return {
        is_complete: true,
        words: [],
        rows: [{ id: 'word-genre-crime', name: { key: 'search_word', words: [{ id: 'genre-crime', genre: 'crime' }] }, titles: ['series-2002'] }],
        genres: [],
        titles: buildTitlesMap(['series-2002'], lang, false),
      };
    }
    return null;
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  setSearchText(page, 'zzzz');
  await waitUntil(() => page.screen.querySelector('.search-window').textContent.includes('Nothing found for “zzzz”'));
  assert.deepEqual(page.screen.querySelectorAll('.search-word').map((w) => w.textContent), ['Crime'], 'words remain on left as the way out');

  // Done with nothing found stays on the field (closed)
  page.press('Enter');
  const field = page.screen.querySelector('.tv-field');
  assert.equal(focused(page), field, 'stays on field when nothing found');
  assert.equal(field.classList.contains('is-open'), false, 'field closes on Done');

  // Right from field stays when wall is empty
  page.press('ArrowRight');
  assert.equal(focused(page), field, 'stays on left when wall is empty');

  // Navigate down to Crime word and press OK -> opens Crime titles!
  page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Crime');
  page.press('Enter');
  await waitUntil(() => focused(page)?.dataset.id === 'series-2002');
});

test('8. TV Done lands on first result as soon as ready; physical keyboard types from anywhere on the page', async () => {
  const gate = makeDeferred();
  svc.state.searchBuilder = async ({ q, buildTitlesMap, lang }) => {
    if (q !== 'lantern') return null;
    await gate.promise;
    return {
      is_complete: true,
      words: [],
      rows: [{ id: 'results', name: { key: 'search_results' }, titles: ['movie-2001', 'movie-2004'] }],
      genres: [],
      titles: buildTitlesMap(['movie-2001', 'movie-2004'], lang, false),
    };
  };

  const page = await openApp('/?view=tv&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.search-word').length === 4);

  // Type "lantern" while fetch is gated, press Done (Enter) before results arrive
  setSearchText(page, 'lantern');
  page.press('Enter');
  assert.equal(page.screen.querySelector('.tv-field').classList.contains('is-open'), false, 'Done closes keyboard');

  // As soon as results arrive, remote lands on the first result!
  gate.resolve();
  await waitUntil(() => focused(page)?.classList.contains('card'));
  assert.equal(focused(page).dataset.id, 'movie-2001', 'lands on first result as soon as it arrives');

  // Typing with real keys from the wall updates the field and searches!
  page.press('Backspace');
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'lanter');
  page.press('n');
  assert.equal(page.screen.querySelector('.tv-field-input').value, 'lantern');
});

test('9. Laptop and phone: words bar, multiple named rows, picking word fills input, typing lets go, Back from film keeps scroll and cards from memory', async () => {
  let refreshGate = null;
  let extra = false;
  svc.state.searchBuilder = async ({ q, word, buildTitlesMap, lang }) => {
    if (q === 'marv') {
      if (refreshGate) await refreshGate.promise;
      const r2 = extra ? ['movie-2003', 'movie-2004'] : ['movie-2003'];
      return {
        is_complete: true,
        words: [
          { id: 'maker-marvel', name: 'Marvel' },
          { id: 'genre-comedy', genre: 'comedy' },
        ],
        rows: [
          { id: 'word-maker-marvel', name: { key: 'search_word', words: [{ id: 'maker-marvel', name: 'Marvel' }] }, titles: ['movie-2001', 'series-2002'] },
          { id: 'results', name: { key: 'search_results' }, titles: r2 },
        ],
        genres: [],
        titles: buildTitlesMap(['movie-2001', 'series-2002', ...r2], lang, false),
      };
    }
    if (word === 'maker-marvel') {
      return {
        is_complete: true,
        words: [],
        rows: [{ id: 'word-maker-marvel', name: { key: 'search_word', words: [{ id: 'maker-marvel', name: 'Marvel' }] }, titles: ['movie-2001'] }],
        genres: [],
        titles: buildTitlesMap(['movie-2001'], lang, false),
      };
    }
    return null;
  };

  for (const view of ['desktop', 'phone']) {
    refreshGate = null;
    extra = false;
    const page = await openApp(`/?view=${view}&profile=maple-nora#/search`, { storedEntries: deviceEntries('maple') });
    await waitUntil(() => page.screen.querySelector('.search-input'));
    const input = page.screen.querySelector('.search-input');
    assert.equal(page.screen.querySelector('.search-words').hidden, true, `${view}: words hidden while empty`);

    // Type "marv" -> words bar + 2 named rows
    input.value = 'marv';
    input.fire('input');
    await waitUntil(() => page.screen.querySelectorAll('.search-row').length === 2);
    assert.equal(page.screen.querySelector('.search-words').hidden, false);
    assert.deepEqual(page.screen.querySelectorAll('.search-word').map((b) => b.textContent), ['Marvel', 'Comedy']);
    assert.deepEqual(page.screen.querySelectorAll('.search-row').map((s) => s.querySelector('h2').textContent), ['Marvel', 'Results']);

    // Scroll down, open a film, gate quiet refresh, press Back -> instant cards & scroll restored!
    const menu = page.screen.querySelector('.search-menu');
    menu.scrollTop = 360;
    page.screen.querySelector('.search-row').querySelector('.card').click();
    await waitUntil(() => page.screen.querySelector('.btn-main'));

    refreshGate = makeDeferred();
    extra = true;
    page.press('Escape');

    const backMenu = page.screen.querySelector('.search-menu');
    assert.equal(backMenu.scrollTop, 360, `${view}: scroll position restored immediately`);
    assert.equal(backMenu.querySelectorAll('.search-row').length, 2, `${view}: rows restored immediately from memory`);
    assert.equal(backMenu.querySelectorAll('.search-word').length, 2, `${view}: words restored immediately from memory`);

    refreshGate.resolve();
    await waitUntil(() => page.screen.querySelectorAll('.search-row')[1].querySelectorAll('.card').length === 2);
    assert.equal(backMenu.scrollTop, 360, `${view}: quiet merge does not jump scroll`);

    // Pick word "Marvel" -> puts "Marvel" into field, shows its titles; typing afterwards lets go of word!
    backMenu.querySelector('.search-word').click();
    const backInput = backMenu.querySelector('.search-input');
    assert.equal(backInput.value, 'Marvel', `${view}: picking word puts it in the field`);
    await waitUntil(() => backMenu.querySelectorAll('.search-row').length === 1 && backMenu.querySelector('.search-row').querySelectorAll('.card').length === 1);

    // Typing lets go of the word
    refreshGate = null;
    extra = false;
    backInput.value = 'marv';
    backInput.fire('input');
    await waitUntil(() => backMenu.querySelectorAll('.search-row').length === 2);
  }
});

test('10. Demo (?demo=1) provides words (genres and invented maker "Sunbeam") across TV, laptop and phone', async () => {
  // TV demo
  const tv = await openApp('/?demo=1&view=tv&profile=alex#/search', { demo: true });
  setSearchText(tv, 'sunb');
  assert.deepEqual(tv.screen.querySelectorAll('.search-word').map((w) => w.textContent), ['Sunbeam']);
  assert.equal(tv.screen.querySelector('.search-window').querySelector('h2').textContent, 'Sunbeam');
  // Pick Sunbeam word
  tv.press('ArrowDown', 'Enter');
  assert.equal(tv.screen.querySelector('.tv-field-input').value, 'Sunbeam');
  assert.ok(focused(tv).classList.contains('card'));

  // Desktop & phone demo: genre word + invented maker word
  for (const view of ['desktop', 'phone']) {
    const page = await openApp(`/?demo=1&view=${view}&profile=alex#/search`, { demo: true });
    const input = page.screen.querySelector('.search-input');
    input.value = 'com';
    input.fire('input');
    assert.ok(page.screen.querySelectorAll('.search-word').some((w) => w.textContent === 'Comedy'), `${view} genre word`);
    input.value = 'sunb';
    input.fire('input');
    assert.deepEqual(page.screen.querySelectorAll('.search-word').map((w) => w.textContent), ['Sunbeam'], `${view} maker word`);
    page.screen.querySelector('.search-word').click();
    assert.equal(input.value, 'Sunbeam');
    assert.ok(page.screen.querySelector('.search-row').querySelectorAll('.card').length >= 3, `${view} maker titles`);
  }
});

test('11. CSS compliance: TV search obeys Chromium 56 rules (>=28px, no grid/gap/inset/:is/aspect-ratio/clamp/min), laptop/phone words >=44px', () => {
  const tvCss = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');
  const searchBlock = tvCss.slice(tvCss.indexOf('/* Search:'), tvCss.indexOf('.tv .player'));
  assert.ok(searchBlock.length > 200, 'TV search CSS block found');
  assert.doesNotMatch(searchBlock, /\b(display:\s*grid|gap:|inset:|aspect-ratio|clamp\(|min\()|:is\(|:focus-visible|:focus-within|border(?:-bottom)?\s*:|box-shadow/, 'TV search CSS is Chromium 56 safe and has no borders or shadows');
  for (const [, px] of searchBlock.matchAll(/font-size:\s*([\d.]+)px/g)) {
    assert.ok(Number(px) >= 28, `TV search font-size >= 28px (got ${px}px)`);
  }

  for (const name of ['desktop.css', 'phone.css']) {
    const css = readFileSync(new URL(`../site/css/${name}`, import.meta.url), 'utf8');
    const rule = css.match(/\.search-word \{[^}]+\}/)?.[0] ?? '';
    const h = Number(rule.match(/min-height:\s*(\d+)px/)?.[1] ?? 0);
    assert.ok(h >= 44, `${name} .search-word min-height >= 44px (got ${h}px)`);
  }
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');
  assert.match(phoneCss, /\.phone \.search-words \{[^}]*overflow:\s*auto hidden/, 'phone words line slides sideways');
});
