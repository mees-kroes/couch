// End-to-end tests for the Live TV browse page across TV, Desktop, and Phone:
// chips, virtualization (200-row walk), loading placeholders, live picture renewal & fallback,
// clock & rollover, events, saving -> Your channels, Back & noteOn return, BigNumber, demo & legacy modes.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { resetBridge } from '../site/js/bridge.js';
import { aheadMs, noteClock } from '../site/js/clock.js';
import { registerLanguage, resetLanguages, speak } from '../site/js/language.js';
import { forgetLines, forgetMine, lastList, lineOf, livePicture, noteOn, notePictureGone, rememberList, takeOn } from '../site/js/live-data.js';
import { CHIP_MS, LIVE_PERIODIC_MS, eventLine } from '../site/js/live-view.js';
import { splitChannels } from '../site/js/live.js';
import { source } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref?.(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref?.(); return t; };

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });

beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.notReadyProfiles.clear();
  svc.state.requests.length = 0;
  svc.state.lineAsks.length = 0;
  svc.state.lineWait = null;
  svc.state.lineFails = false;
  svc.state.lineChannels = null;
  svc.state.livePlan = null;
  svc.state.liveTimeOffsetMs = 0;
  svc.state.searchBuilder = null;
  svc.state.imagesPrefix = IMAGES_PREFIX;
  svc.state.resetMutable();
  svc.state.hasLiveTv = true;
  if (!svc.state.can.includes('lists')) svc.state.can = [...svc.state.can, 'lists'];
  forgetLines();
  forgetMine('maple-nora');
  forgetMine('maple-milo');
});

afterEach(async () => {
  await flush(60); // what a page still asked gets its answer before the next check sets a clock of its own
  svc.state.lineWait = null;
  svc.state.lineFails = false;
  svc.state.lineChannels = null;
  svc.state.livePlan = null;
  svc.state.liveTimeOffsetMs = 0;
  svc.state.searchBuilder = null;
  svc.state.imagesPrefix = IMAGES_PREFIX;
  forgetLines();
  forgetMine('maple-nora');
  forgetMine('maple-milo');
  resetLanguages();
});

function deviceEntries(household = 'maple', extra = []) {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })], ...extra];
}

async function openApp(path, { storedEntries = deviceEntries('maple'), viewW = 1280, viewH = 800, couchPlayer = undefined } = {}) {
  resetBridge();
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  globalThis.innerWidth = viewW;
  globalThis.innerHeight = viewH;
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?lp=${run++}`);
  return page;
}

const waitMs = (ms = 15) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(12);
  }
  throw new Error('Timed out waiting for condition');
}
async function flush(n = 30) {
  for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r));
}

const listRowOf = (page, view) => page.screen.querySelector(view === 'tv' ? '.live-chip-lists' : '.live-chips-lists');
const kindRowOf = (page, view) => page.screen.querySelector(view === 'tv' ? '.live-chip-kinds' : '.live-chips-kinds');
const tileSel = (view) => (view === 'phone' ? '.channel-row[data-channel]' : '.live-tile[data-channel]');

function makeLargeChannels(nlCount = 1000) {
  const nowMs = Date.now();
  const list = [];
  const kinds = ['general', 'sport', 'movies', 'news'];
  for (let i = 0; i < nlCount; i++) {
    list.push({
      id: `ch-big-${i + 1}`,
      number: i + 1,
      name: `Big Channel ${i + 1}`,
      country: 'NL',
      kind: kinds[i % kinds.length],
      logo: 'live-bright.png',
      picture: i !== 2, // channel #3 has picture: false
      sources: 1,
      deadSources: new Set(),
      now: i === 1 ? null : { name: `Show ${i + 1}`, start_at: nowMs - 15 * 60 * 1000, end_at: nowMs + 45 * 60 * 1000 },
      next: i === 1 ? null : { name: `Next Show ${i + 1}`, start_at: nowMs + 45 * 60 * 1000, end_at: nowMs + 105 * 60 * 1000 },
    });
  }
  // Events in NL (no number, starts_at + about, no now/next).
  const today = new Date(nowMs);
  today.setHours(20, 20, 0, 0);
  const later = new Date(today.getTime() + 3 * 86400000);
  later.setHours(18, 45, 0, 0);
  list.push({
    id: 'ch-ev-1',
    number: null,
    name: 'Match One',
    country: 'NL',
    kind: 'events',
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    deadSources: new Set(),
    now: null,
    next: null,
    starts_at: today.getTime(),
    about: 'Lantern Cup',
  });
  list.push({
    id: 'ch-ev-2',
    number: null,
    name: 'Match Two',
    country: 'NL',
    kind: 'events',
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    deadSources: new Set(),
    now: null,
    next: null,
    starts_at: later.getTime(),
    about: 'Harbour Cup',
  });
  // Radio channel (number 801) to test BigNumber across radio.
  list.push({
    id: 'ch-radio-801',
    number: 801,
    name: 'FM Gold',
    country: 'NL',
    kind: 'radio',
    logo: 'live-bright.png',
    picture: false,
    sources: 1,
    deadSources: new Set(),
    now: null,
    next: null,
  });
  // BE with 2 kinds (general, sport).
  for (let i = 0; i < 6; i++) {
    list.push({
      id: `ch-be-big-${i + 1}`,
      number: i + 1,
      name: `Belgian ${i + 1}`,
      country: 'BE',
      kind: i < 3 ? 'general' : 'sport',
      logo: 'live-bright.png',
      picture: true,
      sources: 1,
      deadSources: new Set(),
      now: { name: `BE Show ${i + 1}`, start_at: nowMs - 10 * 60 * 1000, end_at: nowMs + 50 * 60 * 1000 },
      next: null,
    });
  }
  // DE with only 1 kind (general) -> kinds list has [all, general], wait: test single-kind rule with empty kinds or 1 kind.
  // ZZ (Other) last.
  list.push({
    id: 'ch-zz-1',
    number: 1,
    name: 'World Feed',
    country: 'ZZ',
    kind: 'news',
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    deadSources: new Set(),
    now: null,
    next: null,
  });
  return list;
}

// 1. Opening, chips, list & kind switching, server fallback, URL unchanged ---

test('TV, Desktop and Phone: opens on own country with all kinds, two chip rows, chooses list & kind without changing URL, handles server fallback', async (t) => {
  svc.state.lineChannels = makeLargeChannels(40);

  for (const view of ['tv', 'desktop', 'phone']) {
    forgetLines();
    const page = await openApp(`/?view=${view}&profile=maple-nora#/live`);
    await waitUntil(() => page.screen.querySelectorAll(tileSel(view)).length >= 4);

    // Opens on own country (nl) with all kinds.
    const lists = listRowOf(page, view);
    const kinds = kindRowOf(page, view);
    assert.equal(lists.hidden, false, `${view}: list chips shown`);
    assert.equal(kinds.hidden, false, `${view}: kind chips shown`);
    const listCodes = lists.querySelectorAll('.live-chip').map((b) => b.dataset.list);
    assert.equal(listCodes[0], 'nl', `${view}: own country first when mine empty`);
    assert.equal(listCodes[listCodes.length - 1], 'zz', `${view}: ZZ (Other) last`);
    assert.equal(lists.querySelector('.live-chip.is-current').dataset.list, 'nl', view);
    assert.equal(kinds.querySelector('.live-chip.is-current').dataset.kind, 'all', view);

    // Heading: none on TV, "Live TV" on desktop and phone.
    if (view === 'tv') assert.equal(page.screen.querySelector('.live-heading'), null);
    else assert.equal(page.screen.querySelector('h1').textContent, 'Live TV');

    const hashBefore = location.hash;

    // Choose kind "sport" -> starts at first sport channel, URL unchanged.
    kinds.querySelectorAll('.live-chip').find((b) => b.dataset.kind === 'sport').click();
    await waitUntil(() => page.screen.querySelector(tileSel(view))?.dataset?.channel === 'ch-big-2');
    assert.equal(kinds.querySelector('.live-chip.is-current').dataset.kind, 'sport', view);
    assert.equal(location.hash, hashBefore, `${view}: URL unchanged after kind pick`);

    // Choose list "be" -> kind resets to "all", rememberList('be'), starts at first BE channel, URL unchanged.
    lists.querySelectorAll('.live-chip').find((b) => b.dataset.list === 'be').click();
    await waitUntil(() => page.screen.querySelector(tileSel(view))?.dataset?.channel === 'ch-be-big-1');
    assert.equal(lists.querySelector('.live-chip.is-current').dataset.list, 'be', view);
    assert.equal(kinds.querySelector('.live-chip.is-current').dataset.kind, 'all', `${view}: list change resets kind to all`);
    assert.equal(lastList('maple-nora'), 'be', `${view}: rememberList persisted`);
    assert.equal(location.hash, hashBefore, `${view}: URL unchanged after list pick`);

    // Pressing tile navigates to play with { list: 'be', kind: 'all' }.
    page.screen.querySelector(tileSel(view)).click();
    await waitUntil(() => page.screen.querySelector('.player.is-live'));
    assert.equal(page.screen.querySelector('.player.is-live') !== null, true);

    // Reset remembered list and channel for next view.
    rememberList('nl', 'maple-nora');
    takeOn();
  }

  // Server fallback: opening #/live/xx (unknown country) or empty mine shows what line.list/line.kind answer with.
  forgetLines();
  const fallback = await openApp('/?view=desktop&profile=maple-milo#/live/xx');
  await waitUntil(() => fallback.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  assert.equal(listRowOf(fallback, 'desktop').querySelector('.live-chip.is-current').dataset.list, 'nl', 'unknown country falls back to NL');
  assert.equal(kindRowOf(fallback, 'desktop').querySelector('.live-chip.is-current').dataset.kind, 'all');

  // Route with explicit list & kind (#/live/be/sport) opens straight on BE sport.
  forgetLines();
  const direct = await openApp('/?view=desktop&profile=maple-nora#/live/be/sport');
  await waitUntil(() => direct.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel === 'ch-be-big-4');
  assert.equal(listRowOf(direct, 'desktop').querySelector('.live-chip.is-current').dataset.list, 'be');
  assert.equal(kindRowOf(direct, 'desktop').querySelector('.live-chip.is-current').dataset.kind, 'sport');

  // TV chip dwell (CHIP_MS = 250ms) and immediate choice on OK / Down.
  forgetLines();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    for (let i = 0; i < 60 && tv.screen.querySelectorAll('.live-tile[data-channel]').length < 4; i++) await new Promise((r) => setImmediate(r));
    // Up -> kinds (chosen 'all') -> Up -> lists (chosen 'nl').
    tv.press('ArrowUp');
    assert.equal(tv.screen.querySelector('.is-focus').dataset.kind, 'all');
    tv.press('ArrowUp');
    assert.equal(tv.screen.querySelector('.is-focus').dataset.list, 'nl');

    // Move right to 'be': not chosen yet before 250ms.
    tv.press('ArrowRight');
    assert.equal(tv.screen.querySelector('.is-focus').dataset.list, 'be');
    t.mock.timers.tick(CHIP_MS - 50);
    assert.equal(listRowOf(tv, 'tv').querySelector('.live-chip.is-current').dataset.list, 'nl', 'not chosen before 250ms dwell');

    // At 250ms -> chosen automatically!
    t.mock.timers.tick(60);
    for (let i = 0; i < 60 && tv.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel !== 'ch-be-big-1'; i++) await new Promise((r) => setImmediate(r));
    assert.equal(listRowOf(tv, 'tv').querySelector('.live-chip.is-current').dataset.list, 'be', 'chosen after 250ms dwell');

    // Move left back to 'nl' and press Down immediately -> chooses 'nl' at once and lands on kinds!
    tv.press('ArrowLeft', 'ArrowDown');
    for (let i = 0; i < 60 && tv.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel !== 'ch-big-1'; i++) await new Promise((r) => setImmediate(r));
    assert.equal(listRowOf(tv, 'tv').querySelector('.live-chip.is-current').dataset.list, 'nl', 'Down chooses list immediately');
    assert.equal(tv.screen.querySelector('.is-focus').dataset.kind, 'all', 'Down from lists lands on chosen kind');
  } finally {
    t.mock.timers.reset();
  }
});

// 2. Long list (1000 channels): 200 rows down on TV + Desktop & Phone virtualization + fast move picture settle ---

test('Long list: 200 rows down on TV keeps <= 20 tile nodes, bounded service questions, reuses nodes, and settles pics after fast move', async (t) => {
  svc.state.lineChannels = makeLargeChannels(1000);
  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  const initialNodes = new Set(tv.screen.querySelectorAll('.live-tile'));
  let maxDomTiles = initialNodes.size;
  let reusedCount = 0;

  // Walk 200 rows down on TV (from row 0 to row 200 = channel #801).
  for (let row = 0; row < 200; row++) {
    tv.press('ArrowDown');
    const cur = tv.screen.querySelectorAll('.live-tile');
    if (cur.length > maxDomTiles) maxDomTiles = cur.length;
    if (row === 5) {
      for (const node of cur) if (initialNodes.has(node)) reusedCount += 1;
    }
  }
  await waitUntil(() => tv.screen.querySelector('.is-focus')?.dataset?.channel === 'ch-big-801', 4000);

  assert.ok(maxDomTiles <= 20, `TV never mounts more than 5 rows (20 tiles); saw max ${maxDomTiles}`);
  assert.ok(reusedCount > 0, `off-screen tile DOM nodes are recycled (reused ${reusedCount})`);
  assert.equal(tv.screen.querySelector('.is-focus').dataset.channel, 'ch-big-801');

  // Fast walking skips passed-over middle parts and fetches only the destination and the last few parts (nowhere near 200).
  const partAsks = svc.state.lineAsks.filter((a) => a.list === 'NL' && a.kind === 'all');
  assert.ok(partAsks.length >= 2 && partAsks.length <= 12, `bounded service questions (${partAsks.length} parts for 200 rows)`);

  // Fast move (< 200ms between moves) shows text immediately and defers pictures until 150ms after last move.
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    tv.press('ArrowDown'); // row 201 (first move sets lastMoveAt)
    t.mock.timers.tick(50);
    tv.press('ArrowDown'); // row 202 (< 200ms -> fast move!)
    t.mock.timers.tick(50);
    tv.press('ArrowDown'); // row 203 (new row enters at 205, fast!)
    // Newly mounted row 204/205 has channel name right away, picture deferred until 150ms settle.
    const row203 = tv.screen.querySelector('.is-focus');
    assert.equal(row203.querySelector('.live-name').textContent, 'Big Channel 813');
    const bottomTile = tv.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-big-821');
    if (bottomTile) {
      assert.equal(bottomTile.querySelector('.live-name').textContent, 'Big Channel 821');
      assert.equal(bottomTile.querySelector('.live-still'), null, 'fast move defers picture on newly entering tile');
      t.mock.timers.tick(160);
      assert.ok(bottomTile.querySelector('.live-still'), 'picture hydrates 150ms after last move');
    }
  } finally {
    t.mock.timers.reset();
  }

  // Desktop virtualization with 1000 channels.
  forgetLines();
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { viewW: 1280, viewH: 800 });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  const deskInitial = desk.screen.querySelectorAll('.live-tile').length;
  assert.ok(deskInitial > 0 && deskInitial <= 40, `Desktop virtualizes 1000 channels (${deskInitial} tiles)`);
  desk.screen.querySelector('.desk-live').scrollTop = 12000;
  desk.screen.querySelector('.desk-live').fire('scroll');
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').some((n) => Number(n.querySelector('.live-num')?.textContent) > 150));
  assert.ok(desk.screen.querySelectorAll('.live-tile').length <= 44, 'Desktop stays bounded deep in list');

  // Phone virtualization with 1000 channels.
  forgetLines();
  const phone = await openApp('/?view=phone&profile=maple-nora#/live', { viewW: 390, viewH: 844 });
  await waitUntil(() => phone.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  assert.ok(phone.screen.querySelectorAll('.channel-row').length <= 20, 'Phone virtualizes 1000 channels');
  phone.screen.querySelector('.phone-page').scrollTop = 96 * 120;
  phone.screen.querySelector('.phone-page').fire('scroll');
  await waitUntil(() => phone.screen.querySelectorAll('.channel-row[data-channel]').some((n) => Number(n.querySelector('.live-num')?.textContent) > 100));
  assert.ok(phone.screen.querySelectorAll('.channel-row').length <= 20, 'Phone stays bounded deep in list');
});

// 3. A place still on its way: empty dark tile, focusable, OK does nothing until filled ---

test('A place still on its way: calm empty dark tile, focusable on TV, OK does nothing until part arrives, then plays', async () => {
  svc.state.lineChannels = makeLargeChannels(300);
  let releasePart;
  const gate = new Promise((r) => { releasePart = r; });
  svc.state.lineWait = async (params) => {
    if (Number(params.from) >= 60) await gate;
  };

  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  // Move to row 15 (index 60 = part 1, still held at gate!).
  for (let i = 0; i < 15; i++) tv.press('ArrowDown');
  const slot = tv.screen.querySelector('.is-focus');
  assert.ok(slot, 'focus stands on the empty slot');
  assert.ok(slot.classList.contains('is-empty-slot'), 'marked as empty slot');
  assert.equal(slot.dataset.channel, undefined, 'no channel id yet');
  assert.equal(slot.querySelector('.live-still'), null, 'no picture yet');

  // OK does nothing while slot is empty.
  tv.press('Enter');
  assert.equal(tv.screen.querySelector('.player'), null, 'OK on empty slot does not open player');

  // Release part -> slot fills in place, focus stays on it, now OK plays!
  releasePart();
  await waitUntil(() => tv.screen.querySelector('.is-focus')?.dataset?.channel === 'ch-big-61');
  assert.equal(tv.screen.querySelector('.is-focus'), slot, 'same DOM slot filled in place');
  assert.equal(slot.classList.contains('is-empty-slot'), false);
  assert.equal(slot.querySelector('.live-name').textContent, 'Big Channel 61');
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.player.is-live'));
});

// 4. Pictures: live still URL, 30s/10s renewal, isAsleep under menu/rail, no picture & 404 fallback ---

test('Pictures: live still URL, 30s all / 10s standing renewal, isAsleep under menu/rail, picture:false and 404 fallback', async (t) => {
  svc.state.lineChannels = makeLargeChannels(20);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1700000000000 });
  try {
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(60);
    const tile1 = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-big-1');
    const tile2 = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-big-2');
    const tile3 = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-big-3');
    assert.ok(tile1 && tile2 && tile3);

    // Channel 1 has live picture URL with -s.jpg?t=...
    const src0 = tile1.querySelector('.live-still').getAttribute('src');
    assert.match(src0, /\/live\/ch-big-1-s\.jpg\?t=\d+$/);
    tile1.querySelector('.live-still').fire('load');

    // Channel 3 has picture: false -> dark tile with centered logo, no .live-still.
    assert.ok(tile3.querySelector('.live-pic').classList.contains('is-no-pic'));
    assert.equal(tile3.querySelector('.live-still'), null);
    assert.ok(tile3.querySelector('.live-center').querySelector('.ch-logo'));

    // Channel 1 is focused (standing) -> after 10s, tile1 renews while tile2 does NOT yet renew.
    const tile2Src0 = tile2.querySelector('.live-still').getAttribute('src');
    t.mock.timers.tick(10000);
    const tile1Stills = tile1.querySelectorAll('.live-still');
    assert.notEqual(tile1Stills[tile1Stills.length - 1].getAttribute('src'), src0, 'standing tile renews every 10s');
    assert.equal(tile2.querySelectorAll('.live-still').length, 1, 'non-standing tile waits for 30s');
    tile1Stills[tile1Stills.length - 1].fire('load');

    // At 30s total, non-standing tile2 also renews!
    t.mock.timers.tick(20000);
    const tile2Stills = tile2.querySelectorAll('.live-still');
    assert.notEqual(tile2Stills[tile2Stills.length - 1].getAttribute('src'), tile2Src0, 'all visible tiles renew at 30s');
    tile2Stills[tile2Stills.length - 1].fire('load');

    // Open menu (Hold OK) -> pics go asleep (no renewal while menu lies over the page!).
    tv.down('Enter');
    t.mock.timers.tick(500);
    tv.up('Enter');
    assert.ok(tv.screen.querySelector('.ask'), 'context menu opened');
    const srcBeforeAsleep = tile1.querySelectorAll('.live-still').at(-1).getAttribute('src');
    t.mock.timers.tick(40000);
    assert.equal(tile1.querySelectorAll('.live-still').at(-1).getAttribute('src'), srcBeforeAsleep, 'no renewal while menu is open');
    tv.press('Escape'); // close menu

    // 404 on a channel's live picture -> falls back to centered logo.
    const tile4 = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-big-4');
    const tile4Stills = tile4.querySelectorAll('.live-still');
    tile4Stills[tile4Stills.length - 1].fire('error');
    // Remove any older unloaded still left from crossfade if present, or verify on a fresh error before load:
    const tile5 = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-big-5');
    for (const img of [...tile5.querySelectorAll('.live-still')]) img.fire('error');
    assert.ok(tile5.querySelector('.live-pic').classList.contains('is-no-pic'));
    assert.ok(tile5.querySelector('.live-center').querySelector('.ch-logo'));
  } finally {
    t.mock.timers.reset();
  }
});

// 5. Clock (30s) and end of programme (rollover + line.renew) ---

test('Clock moves bars in place every 30s; end of programme rolls over in place and calls line.renew', async (t) => {
  const baseNow = 1700000000000;
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: baseNow });
  try {
    svc.state.lineChannels = makeLargeChannels(12);
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(60);

    const tile = tv.screen.querySelector('.live-tile.is-focus');
    assert.equal(tile.dataset.channel, 'ch-big-1');
    assert.equal(tile.querySelector('.live-sub').textContent, 'Show 1');
    const readScale = () => parseFloat(tile.querySelector('.live-face').querySelector('.bar').querySelector('i').style.transform.match(/scaleX\(([\d.]+)\)/)[1]);
    const s0 = readScale();

    // 60s -> two 30s ticks update bar in place without losing focus.
    t.mock.timers.tick(60000);
    assert.ok(readScale() > s0, 'progress bar moved forward');
    assert.equal(tv.screen.querySelector('.live-tile.is-focus'), tile, 'focus did not move');

    // Past endAt (+45m -> tick 45m): next programme takes over in place and line.renew asks /api/live.
    const asksBefore = svc.state.lineAsks.length;
    t.mock.timers.tick(45 * 60 * 1000);
    assert.equal(tile.querySelector('.live-sub').textContent, 'Next Show 1', 'programme rolled over in place');
    await flush(40);
    assert.ok(svc.state.lineAsks.length > asksBefore, 'line.renew re-asked service for visible range');
    assert.equal(tv.screen.querySelector('.live-tile.is-focus'), tile, 'same tile focused across renew');
  } finally {
    t.mock.timers.reset();
  }
});

for (const hours of [1, -1]) {
  test(`A device whose clock is ${hours > 0 ? 'an hour ahead' : 'an hour behind'} shows what is on by the clock of the service`, async (t) => {
    const off = -hours * 3600000; // the service, seen from the device
    t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1700000000000 });
    try {
      forgetLines();
      svc.state.lineChannels = makeLargeChannels(12);
      svc.state.clockAheadMs = off;
      svc.state.liveTimeOffsetMs = off;
      const tv = await openApp('/?view=tv&profile=maple-nora#/live');
      await flush(60);
      const tile = tv.screen.querySelector('.live-tile.is-focus');
      const share = () => parseFloat(tile.querySelector('.bar').querySelector('i').style.transform.match(/scaleX\(([\d.]+)\)/)[1]);
      assert.equal(tile.querySelector('.live-sub').textContent, 'Show 1', 'what is on now');
      const was = share();
      assert.ok(was > 0 && was < 1, String(was));
      const asks = svc.state.lineAsks.length;
      t.mock.timers.tick(3 * 60000);
      await flush(20);
      assert.ok(share() > was, 'the line moves on');
      assert.equal(svc.state.lineAsks.length, asks, 'nothing is asked again while the programme runs');
      t.mock.timers.tick(45 * 60000);
      assert.equal(tile.querySelector('.live-sub').textContent, 'Next Show 1', 'the next one takes over in time');
      tv.press('Escape');
    } finally {
      svc.state.clockAheadMs = 0;
      svc.state.liveTimeOffsetMs = 0;
      noteClock(Date.now());
      t.mock.timers.reset();
    }
  });
}

test('The way an answer took is no wrong clock, and an older service says nothing about it', () => {
  noteClock(Date.now());
  assert.equal(aheadMs(), 0);
  noteClock(Date.now() + 9000);
  assert.equal(aheadMs(), 0);
  noteClock(undefined);
  assert.equal(aheadMs(), 0);
});

// 6. Events: no number, no bar, today "HH:MM · about", another day with short weekday in page language ---

test('Events: no channel number, no progress bar, start time + about (today and another day in en/nl)', async () => {
  const now = new Date(2026, 11, 30, 14, 0, 0); // Wed 30 Dec 2026 14:00
  const todayStart = new Date(2026, 11, 30, 20, 20, 0).getTime();
  const satStart = new Date(2027, 0, 2, 18, 45, 0).getTime();

  speak('en');
  assert.equal(eventLine({ startsAt: todayStart, about: 'Lantern Cup' }, now), '20:20 · Lantern Cup');
  const enOther = eventLine({ startsAt: satStart, about: 'Harbour Cup' }, now);
  assert.match(enOther, /18:45 · Harbour Cup$/);
  assert.ok(enOther.length > '18:45 · Harbour Cup'.length, `includes short weekday in EN: ${enOther}`);

  const nlJson = JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8'));
  registerLanguage('nl', nlJson);
  speak('nl');
  const nlOther = eventLine({ startsAt: satStart, about: 'Harbour Cup' }, now);
  assert.match(nlOther, /18:45 · Harbour Cup$/);
  assert.notEqual(nlOther, enOther, `short weekday follows page language (${enOther} vs ${nlOther})`);
  resetLanguages();

  // Rendered in all three views under kind "events".
  svc.state.lineChannels = makeLargeChannels(12);
  for (const view of ['tv', 'desktop', 'phone']) {
    forgetLines();
    const page = await openApp(`/?view=${view}&profile=maple-nora#/live/nl/events`);
    await waitUntil(() => page.screen.querySelector(tileSel(view))?.dataset?.channel === 'ch-ev-1');
    const first = page.screen.querySelector(tileSel(view));
    assert.equal(first.querySelector('.live-num'), null, `${view}: event has no number`);
    assert.equal(first.querySelector('.bar'), null, `${view}: event has no progress bar`);
    const subSel = view === 'phone' ? '.channel-now' : '.live-sub';
    assert.equal(first.querySelector(subSel).textContent, '20:20 · Lantern Cup', view);
  }
});

// 7. Saving through the menu makes "Your channels" right when the page is shown again ---

test('Saving through the context menu updates Your channels when Live TV is shown again', async () => {
  // Use default liveChannels (ch-nl-1..380) so PUT /api/live/{id}/saved resolves 200 on fake-service.
  svc.state.lineChannels = null;
  const desk = await openApp('/?view=desktop&profile=solo-bram#/live', { storedEntries: deviceEntries('solo') });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  assert.equal(listRowOf(desk, 'desktop').querySelectorAll('.live-chip').some((b) => b.dataset.list === 'mine'), false, 'bram starts without Your channels');

  // Save channel #1 (ch-nl-1) via three-dots menu.
  desk.screen.querySelector('.card-dots').click();
  const saveBtn = desk.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Save channel');
  assert.ok(saveBtn, 'Save channel item in menu');
  saveBtn.click();
  await waitUntil(() => svc.state.requests.some((r) => r.method === 'PUT' && r.path === '/api/live/ch-nl-1/saved'));
  await waitMs(40);

  // Leave Live TV via rail and show it again -> Your channels chip is there and holds ch-nl-1!
  desk.screen.querySelectorAll('.rail-item').find((b) => b.textContent.includes('Home')).click();
  await waitUntil(() => !desk.screen.querySelector('.desk-live'));
  desk.screen.querySelectorAll('.rail-item').find((b) => b.textContent.includes('Live TV')).click();
  await waitUntil(() => listRowOf(desk, 'desktop')?.querySelectorAll('.live-chip').some((b) => b.dataset.list === 'mine'));

  listRowOf(desk, 'desktop').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'mine').click();
  await waitUntil(() => desk.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel === 'ch-nl-1');
  assert.equal(kindRowOf(desk, 'desktop').hidden, true, 'Your channels has no second chip row');
});

// 8. Back and coming back from the player via noteOn ---

test('Back on TV goes tiles -> chosen list chip at top -> leave; Left opens rail; noteOn lands on right channel across all 3 views', async () => {
  svc.state.lineChannels = makeLargeChannels(120);

  // TV: walk down 8 rows, Back returns to chosen list chip with page at top (scrollY = 0), Back again leaves.
  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  for (let i = 0; i < 8; i++) tv.press('ArrowDown');
  assert.notEqual(tv.screen.querySelector('.live-body').style.transform, 'translate3d(0,0px,0)');

  tv.press('Escape');
  assert.equal(tv.screen.querySelector('.is-focus').dataset.list, 'nl', 'Back in tiles goes to chosen list chip');
  assert.equal(tv.screen.querySelector('.live-body').style.transform, 'translate3d(0,0px,0)', 'page scrolled back to top');

  // Left at column 0 opens rail.
  tv.press('ArrowLeft');
  assert.ok(tv.screen.querySelector('.rail.is-open'), 'Left at left edge opens rail');
  tv.press('ArrowRight');
  assert.ok(!tv.screen.querySelector('.rail.is-open'), 'Right closes rail');

  // Back on chips leaves Live TV.
  tv.press('Escape');
  await waitUntil(() => !tv.screen.querySelector('.live-window'));

  // Coming back from player via noteOn (known index 40 on BE? Let's use NL index 40 -> row 10, scrolled to 2nd visible line!).
  forgetLines();
  const nlLine = lineOf('nl', 'all', 'maple-nora');
  noteOn(nlLine, 40, { id: 'ch-big-41' });
  const tvBack = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tvBack.screen.querySelector('.is-focus')?.dataset?.channel === 'ch-big-41');
  // Row 10 (index 40): scrollY = chipsH (166) + (10 - 1) * 346 = 3280 -> row 10 is on 2nd visible line!
  assert.equal(tvBack.screen.querySelector('.live-body').style.transform, 'translate3d(0,-3280px,0)');

  // Coming back from player via noteOn with unknown index (index: null -> uses line.open({ at: id })) on another list (BE sport)!
  forgetLines();
  const beSport = lineOf('be', 'sport', 'maple-nora');
  noteOn(beSport, null, { id: 'ch-be-big-5' });
  const tvAt = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tvAt.screen.querySelector('.is-focus')?.dataset?.channel === 'ch-be-big-5');
  assert.equal(listRowOf(tvAt, 'tv').querySelector('.live-chip.is-current').dataset.list, 'be');
  assert.equal(kindRowOf(tvAt, 'tv').querySelector('.live-chip.is-current').dataset.kind, 'sport');

  // Desktop & Phone: noteOn scrolls only when target tile is NOT in view.
  forgetLines();
  const dLine = lineOf('nl', 'all', 'maple-nora');
  noteOn(dLine, 1, { id: 'ch-big-2' }); // row 0 -> already in view at scrollTop 0
  const deskNear = await openApp('/?view=desktop&profile=maple-nora#/live', { viewW: 1280, viewH: 800 });
  await waitUntil(() => deskNear.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  assert.equal(deskNear.screen.querySelector('.desk-live').scrollTop, 0, 'Desktop does not scroll when channel is already in view');

  forgetLines();
  noteOn(lineOf('nl', 'all', 'maple-nora'), 60, { id: 'ch-big-61' }); // far down -> scrolls into view
  const deskFar = await openApp('/?view=desktop&profile=maple-nora#/live', { viewW: 1280, viewH: 800 });
  await waitUntil(() => deskFar.screen.querySelectorAll('.live-tile[data-channel]').some((n) => n.dataset.channel === 'ch-big-61'));
  assert.ok(deskFar.screen.querySelector('.desk-live').scrollTop > 0, 'Desktop scrolls when returning channel is out of view');

  forgetLines();
  noteOn(lineOf('nl', 'all', 'maple-nora'), 1, { id: 'ch-big-2' }); // index 1 -> already in view at scrollTop 0
  const phoneNear = await openApp('/?view=phone&profile=maple-nora#/live', { viewW: 390, viewH: 844 });
  await waitUntil(() => phoneNear.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  assert.equal(phoneNear.screen.querySelector('.phone-page').scrollTop, 0, 'Phone does not scroll when channel is already in view');

  forgetLines();
  noteOn(lineOf('nl', 'all', 'maple-nora'), 50, { id: 'ch-big-51' }); // far down -> scrolls into view
  const phoneFar = await openApp('/?view=phone&profile=maple-nora#/live', { viewW: 390, viewH: 844 });
  await waitUntil(() => phoneFar.screen.querySelectorAll('.channel-row[data-channel]').some((n) => n.dataset.channel === 'ch-big-51'));
  assert.ok(phoneFar.screen.querySelector('.phone-page').scrollTop > 0, 'Phone scrolls when returning channel is out of view');
});

// 9. Number keys on TV (BigNumber) ---

test('TV number keys: typing digits shows BigNumber, Back cancels, OK plays found channel', async () => {
  // Default liveChannels (ch-nl-1 = #1, ch-dark-logo = #2, ..., ch-nl-12 = #12) so /play resolves 200.
  svc.state.lineChannels = null;
  const fakePlayer = {
    platform: 'tizen',
    canPlayLive: () => true,
    load() {},
    stop() {},
    play() {},
    pause() {},
    on() {},
    off() {},
    state: () => ({ state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] }),
  };
  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { couchPlayer: fakePlayer });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  const numOverlay = tv.screen.querySelector('.live-number');
  assert.ok(numOverlay && numOverlay.hidden, 'BigNumber overlay present and hidden initially');

  // Type "1", "2" -> shows "12" + "NL Channel 12"; Back cancels cleanly without leaving Live TV.
  tv.press('1', '2');
  await waitUntil(() => !numOverlay.hidden && numOverlay.querySelector('.live-number-name').textContent === 'NL Channel 12');
  assert.equal(numOverlay.querySelector('.live-number-big').textContent, '12');
  tv.press('Escape');
  assert.equal(numOverlay.hidden, true, 'Back cancels number entry');
  assert.ok(tv.screen.querySelector('.live-window'), 'stays on Live TV page after cancelling digits');

  // Type "2" -> shows "Ink Network" and Enter plays it immediately!
  tv.press('2');
  await waitUntil(() => numOverlay.querySelector('.live-number-name').textContent === 'Ink Network');
  tv.press('Enter');
  await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === 'ch-dark-logo'));
  assert.ok(tv.screen.querySelector('.player.is-live'), 'OK during typing plays found channel');
});

// 10. notReady retry, empty state, demo mode (?demo=1), and service without "lists" ---

test('notReady retries after NOT_READY_MS; empty list shows live.empty; legacy service without lists & ?demo=1 work', async (t) => {
  // notReady retry on TV (/api/live? returns 503 not_ready -> stays on waiting tiles -> retries after 10s).
  svc.state.lineChannels = makeLargeChannels(12);
  const origFetch = globalThis.fetch;
  let isNotReady = true;
  globalThis.fetch = async (url, init) => {
    if (isNotReady && String(url).includes('/api/live?')) {
      return new Response(JSON.stringify({ error: 'not_ready' }), { status: 503, headers: { 'content-type': 'application/json' } });
    }
    return origFetch(url, init);
  };
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(50);
    assert.equal(tv.screen.querySelectorAll('.live-tile[data-channel]').length, 0, 'shows calm waiting tiles while notReady');
    assert.ok(tv.screen.querySelectorAll('.live-tile.is-empty-slot').length > 0, 'waiting empty tiles rendered');
    isNotReady = false;
    t.mock.timers.tick(10000);
    await flush(60);
    assert.ok(tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4, 'loads after NOT_READY_MS retry');
  } finally {
    globalThis.fetch = origFetch;
    t.mock.timers.reset();
  }

  // Empty list (NL has only an event -> NL/all has total 0 -> shows live.empty).
  forgetLines();
  svc.state.lineChannels = [{
    id: 'ch-only-ev', number: null, name: 'Only Event', country: 'NL', kind: 'events',
    logo: null, picture: false, sources: 1, deadSources: new Set(), now: null, next: null, starts_at: Date.now() + 3600000, about: 'Cup',
  }];
  const emptyDesk = await openApp('/?view=desktop&profile=maple-nora#/live');
  await waitUntil(() => emptyDesk.screen.querySelector('.live-empty-msg')?.hidden === false);
  assert.equal(emptyDesk.screen.querySelector('.live-empty-msg').textContent, 'No channels right now.');

  // Service WITHOUT 'lists' capability still renders chips & tiles through live-data.js.
  forgetLines();
  forgetMine('maple-nora');
  svc.state.lineChannels = null;
  svc.state.can = svc.state.can.filter((c) => c !== 'lists');
  const legacy = await openApp('/?view=desktop&profile=maple-nora#/live');
  await waitUntil(() => legacy.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  assert.equal(source.can('lists'), false);
  assert.equal(listRowOf(legacy, 'desktop').querySelector('.live-chip.is-current').dataset.list, 'nl');
  assert.equal(kindRowOf(legacy, 'desktop').querySelector('.live-chip.is-current').dataset.kind, 'all');

  // Demo mode (?demo=1) works through the same live-data.js.
  forgetLines();
  forgetMine('alex');
  const demo = install({ url: 'http://127.0.0.1/?demo=1&view=tv&profile=alex#/live' });
  await import(`../site/js/main.js?lp-demo=${run++}`);
  await waitUntil(() => demo.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  assert.equal(listRowOf(demo, 'tv').querySelector('.live-chip.is-current').dataset.list, 'nl');
});

test('the list inside the player and the lists of the pages have names of their own', () => {
  // `.live-list` lies over the picture: a page that uses it too gets its rows on top of its own buttons.
  for (const file of ['live-view.js', 'phone.js', 'desktop.js', 'tv.js', 'search.js']) {
    const js = readFileSync(new URL(`../site/js/${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(js, /['"` ]live-list['"` ]/, file);
  }
});

// 11. Renewed lists on TV and laptop ---

function makeSimpleChannels(n, country = 'NL') {
  const nowMs = Date.now();
  return Array.from({ length: n }, (_, i) => ({
    id: `ch-${country.toLowerCase()}-${i + 1}`,
    number: i + 1,
    name: `${country} Channel ${i + 1}`,
    country,
    kind: 'general',
    logo: 'live-bright.png',
    picture: true,
    sources: 1,
    deadSources: new Set(),
    now: { name: `Show ${i + 1}`, start_at: nowMs - 15 * 60000, end_at: nowMs + 45 * 60000 },
    next: { name: `Next ${i + 1}`, start_at: nowMs + 45 * 60000, end_at: nowMs + 105 * 60000 },
  }));
}

test('a renewed list on TV and laptop stays on the same channel, scrolls on shrink, asks with at= when parts were dropped, and keeps old tiles until new ones arrive', async () => {
  svc.state.lineChannels = makeSimpleChannels(160);
  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  // Inserting a channel at the start keeps the TV remote on ch-nl-5 (now at index 5).
  tv.press('ArrowDown');
  assert.equal(tv.screen.querySelector('.is-focus').dataset.channel, 'ch-nl-5');
  svc.state.lineChannels = [
    { id: 'ch-nl-inserted', number: 1, name: 'Inserted', country: 'NL', kind: 'general', logo: null, picture: false, sources: 1, now: null, next: null },
    ...svc.state.lineChannels,
  ];
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  assert.equal(tv.screen.querySelector('.is-focus').dataset.channel, 'ch-nl-5', 'TV stays on the channel it stood on');

  // Shrinking 160 -> 12 while standing on row 20 clamps to the last channel and scrolls back into view.
  svc.state.lineChannels = makeSimpleChannels(160);
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  for (let i = 0; i < 19; i++) tv.press('ArrowDown');
  await waitUntil(() => tv.screen.querySelector('.is-focus')?.dataset?.channel === 'ch-nl-81');
  const transformBefore = tv.screen.querySelector('.live-body').style.transform;
  svc.state.lineChannels = makeSimpleChannels(12);
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  assert.equal(tv.screen.querySelector('.is-focus')?.dataset?.channel, 'ch-nl-12', 'highlight moves to the last channel there is');
  assert.notEqual(tv.screen.querySelector('.live-body').style.transform, transformBefore, 'wall scrolled back to the shrunken list');

  // Background need() changing the list (cards.clear()): visible tiles keep showing old channels (no dark flash),
  // OK opens the channel a tile shows, and the page asks with at=<id> and re-requests what is on screen.
  forgetLines();
  svc.state.lineChannels = makeSimpleChannels(200);
  const tv2 = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv2.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const line2 = lineOf('nl', 'all', 'maple-nora');
  let releaseFollow;
  const followGate = new Promise((r) => { releaseFollow = r; });
  svc.state.lineWait = async (q) => {
    if (q.at || q.from === '0') await followGate;
  };
  // Move ch-nl-1 to index 100 in the renewed 199-channel list.
  const moved = makeSimpleChannels(199);
  const ch1 = moved.shift();
  moved.splice(100, 0, ch1);
  svc.state.lineChannels = moved;
  svc.state.lineAsks.length = 0;
  line2.need(120, 121);
  await waitUntil(() => line2.at(120));
  await waitMs(30);
  // While at= and from=0 are still in flight, visible tiles must NOT flash dark.
  assert.equal(tv2.screen.querySelectorAll('.live-tile.is-empty-slot').length, 0, 'no flash of dark tiles on renewal');
  assert.equal(tv2.screen.querySelector('.is-focus').dataset.channel, 'ch-nl-1', 'tile keeps showing its old channel');
  assert.equal(svc.state.lineAsks.some((a) => a.at === 'ch-nl-1'), true, 'asks with at=<channel id> when parts were dropped');
  assert.equal(svc.state.lineAsks.some((a) => a.from === '0'), true, 're-requests what is on screen at once');
  // Releasing at=ch-nl-1 scrolls straight to its new place (index 100) and keeps highlight on ch-nl-1.
  releaseFollow();
  await waitUntil(() => line2.indexOf('ch-nl-1') === 100);
  await waitMs(30);
  assert.equal(tv2.screen.querySelector('.is-focus')?.dataset?.channel, 'ch-nl-1', 'remote followed ch-nl-1 to index 100');
  assert.notEqual(tv2.screen.querySelector('.live-body').style.transform, 'translate3d(0,0px,0)', 'scrolled to the channel new place');

  // OK on a tile still showing its old channel while the new part is in flight opens that shown channel.
  forgetLines();
  svc.state.lineChannels = makeSimpleChannels(200);
  svc.state.lineWait = null;
  svc.state.livePlays.length = 0;
  const fakePlayer = {
    platform: 'tizen',
    canPlayLive: () => true,
    load() {},
    stop() {},
    play() {},
    pause() {},
    on() {},
    off() {},
    state: () => ({ state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] }),
  };
  const tv3 = await openApp('/?view=tv&profile=maple-nora#/live', { couchPlayer: fakePlayer });
  await waitUntil(() => tv3.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const line3 = lineOf('nl', 'all', 'maple-nora');
  let releaseHold;
  const hold = new Promise((r) => { releaseHold = r; });
  svc.state.lineWait = async (q) => { if (q.at || q.from === '0') await hold; };
  svc.state.lineChannels = makeSimpleChannels(199);
  line3.need(120, 121);
  await waitUntil(() => line3.at(120));
  assert.equal(line3.at(0), null, 'part 0 was thrown away');
  assert.equal(tv3.screen.querySelector('.is-focus').dataset.channel, 'ch-nl-1', 'tile still shows ch-nl-1');
  tv3.press('Enter');
  await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === 'ch-nl-1'));
  assert.equal(svc.state.livePlays.some((p) => p.channelId === 'ch-nl-1'), true, 'OK opened the channel shown on the tile');
  releaseHold();

  // Laptop: highlight stays on the same channel after insertion and clamps cleanly on shrink.
  svc.state.lineWait = null;
  forgetLines();
  svc.state.lineChannels = makeSimpleChannels(160);
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live');
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 8);
  desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-nl-5').focus();
  assert.equal(document.activeElement.dataset.channel, 'ch-nl-5');
  svc.state.lineChannels = [
    { id: 'ch-nl-inserted', number: 1, name: 'Inserted', country: 'NL', kind: 'general', logo: null, picture: false, sources: 1, now: null, next: null },
    ...svc.state.lineChannels,
  ];
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  assert.equal(document.activeElement.dataset.channel, 'ch-nl-5', 'laptop highlight stays on ch-nl-5 after insertion');

  svc.state.lineChannels = makeSimpleChannels(12);
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  assert.equal(document.activeElement.dataset.channel, 'ch-nl-5', 'ch-nl-5 still present after shrink');
  desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-nl-12').focus();
  svc.state.lineChannels = makeSimpleChannels(4);
  await lineOf('nl', 'all', 'maple-nora').renew(0, 12);
  assert.equal(document.activeElement.dataset.channel, 'ch-nl-4', 'laptop highlight clamps to the last channel when gone');
});

// 12. Offline cold open backoff & recovery when Couch returns ---

test('opening Live TV offline retries at 3s, 6s, 12s, 30s and loads at once when Couch becomes reachable again, never overlapping tries', async (t) => {
  svc.state.lineChannels = makeSimpleChannels(12);
  svc.state.lineFails = true;
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  try {
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(60);
    assert.equal(tv.screen.querySelectorAll('.live-tile.is-empty-slot').length, 8);
    const count = () => svc.state.lineAsks.length;
    const base = count();
    assert.ok(base >= 1);

    // 3s -> first retry, not before 3s.
    t.mock.timers.tick(2999);
    await flush(20);
    assert.equal(count(), base, 'no retry before 3s');
    t.mock.timers.tick(1);
    await flush(40);
    assert.equal(count(), base + 1, 'retries after 3s');

    // 6s -> second retry.
    t.mock.timers.tick(5999);
    await flush(20);
    assert.equal(count(), base + 1);
    t.mock.timers.tick(1);
    await flush(40);
    assert.equal(count(), base + 2, 'retries after 6s');

    // 12s -> third retry.
    t.mock.timers.tick(11999);
    await flush(20);
    assert.equal(count(), base + 2);
    t.mock.timers.tick(1);
    await flush(40);
    assert.equal(count(), base + 3, 'retries after 12s');

    // 30s -> fourth retry, then every 30s.
    t.mock.timers.tick(29999);
    await flush(20);
    assert.equal(count(), base + 3);
    t.mock.timers.tick(1);
    await flush(40);
    assert.equal(count(), base + 4, 'retries after 30s');

    // Never more than one try at a time: hold a retry in flight while reachable signals fire.
    let inFlight = 0;
    let maxInFlight = 0;
    let releaseRetry;
    svc.state.lineWait = async () => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((r) => { releaseRetry = r; });
      inFlight -= 1;
    };
    t.mock.timers.tick(30000);
    await flush(20);
    assert.equal(inFlight, 1);
    source.noteOnline();
    tv.window.fire('online');
    await flush(20);
    assert.equal(maxInFlight, 1, 'never runs two tries at once');
    releaseRetry();
    await flush(40);
    svc.state.lineWait = null;

    // Now Couch becomes reachable again mid-wait -> loads at once without waiting 30s!
    svc.state.lineFails = false;
    const beforeOnline = count();
    source.noteOnline();
    await flush(60);
    assert.equal(count(), beforeOnline + 1, 'retries immediately when Couch is reachable again');
    assert.ok(tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4, 'channels loaded right away');
  } finally {
    svc.state.lineWait = null;
    svc.state.lineFails = false;
    t.mock.timers.reset();
  }
});

// 13. Laptop grid eviction, column alignment, parked focus & incremental DOM patching ---

test('scrolling away from a focused laptop tile keeps columns aligned, parks focus on the grid, jumps to a visible tile on arrow key, and avoids replaceChildren', async () => {
  svc.state.lineChannels = makeSimpleChannels(300);
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { viewW: 1280, viewH: 800 });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  const scroller = desk.screen.querySelector('.desk-live');
  const grid = desk.screen.querySelector('.live-grid');
  assert.equal(grid.getAttribute('tabindex'), '-1', 'grid can hold focus without being in Tab order');

  desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-nl-1').focus();
  let replaceCalled = 0;
  const origReplace = grid.replaceChildren.bind(grid);
  grid.replaceChildren = (...kids) => { replaceCalled += 1; return origReplace(...kids); };

  // Small scroll (1 row): staying tiles keep their exact DOM position without replaceChildren.
  scroller.scrollTop = 260;
  scroller.fire('scroll');
  assert.equal(replaceCalled, 0, 'scrolling never calls replaceChildren over tiles that stay');

  // Deep scroll: focused ch-nl-1 scrolls out -> evicted so columns stay aligned, focus parks on grid.
  scroller.scrollTop = 12000;
  scroller.fire('scroll');
  await waitUntil(() => grid.querySelectorAll('.live-tile[data-channel]').some((n) => n.dataset.channel === 'ch-nl-201'));
  assert.equal(replaceCalled, 0, 'deep scroll never calls replaceChildren');
  assert.notEqual(grid.children[0].querySelector('.live-tile').dataset.channel, 'ch-nl-1', 'focused ch-nl-1 did not follow down to break columns');
  // First mounted child is always column 0 of its row (1-based channel number % 4 === 1).
  const firstNum = Number(grid.children[0].querySelector('.live-num').textContent);
  assert.equal((firstNum - 1) % 4, 0, `first tile in grid stands in column 0 (got #${firstNum})`);
  assert.ok(document.activeElement === grid, 'focus parked on .live-grid when focused tile scrolled out');

  // Next arrow key moves to a tile on screen, not back to the top chips.
  desk.press('ArrowDown');
  assert.ok(document.activeElement.classList.contains('live-tile'), 'arrow key landed on a tile');
  const landedNum = Number(document.activeElement.querySelector('.live-num').textContent);
  assert.ok(landedNum >= 200 && landedNum <= 220, `arrow key landed on a visible on-screen tile (got #${landedNum})`);
});

// 14. TV search channel height, 12-channel cap & lazy below-screen pictures ---

test('TV search shows at most 12 channels, scrolls with their real height, and waits to load pictures further than one row below screen', async () => {
  const tv = await openApp('/?view=tv&profile=maple-nora#/search');
  await waitUntil(() => tv.screen.querySelector('.search-input'));

  // Channels-only search matching 374 fixture channels: capped at 12 and row 4 scrolls into view.
  svc.state.searchBuilder = () => ({ titles: {}, rows: [], words: [], is_complete: true });
  for (const k of ['c', 'h', 'a', 'n']) tv.window.fire('keydown', { key: k });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile').length > 0);
  assert.equal(tv.screen.querySelectorAll('.live-tile').length, 12, 'at most 12 channels in search results');
  tv.press('ArrowRight', 'ArrowDown', 'ArrowDown', 'ArrowDown');
  assert.notEqual(tv.screen.querySelector('.search-wall').style.transform, 'translate3d(0,0,0)', 'row 4 of channels scrolls into view using real 257px tile height');

  // With 4 rows of title results above 12 channels, channel rows further than 1 below the screen wait to load pictures.
  forgetLines();
  const titles = {};
  const ids = [];
  for (let i = 1; i <= 12; i++) {
    const id = `movie-pad-${i}`;
    ids.push(id);
    titles[id] = { kind: 'movie', name: `Chan Movie ${i}`, year: 2024, art: { kind: 'text' } };
  }
  svc.state.searchBuilder = () => ({
    titles,
    rows: [{ id: 'results', name: 'Results', titles: ids }],
    words: [],
    is_complete: true,
  });
  store.query = ''; // a page opened anew starts with an empty field; the two pages of this check share one store
  const tv2 = await openApp('/?view=tv&profile=maple-nora#/search');
  await waitUntil(() => tv2.screen.querySelector('.search-input'));
  for (const k of ['c', 'h', 'a', 'n']) tv2.window.fire('keydown', { key: k });
  await waitUntil(() => tv2.screen.querySelectorAll('.live-tile').length === 12);
  const tiles = tv2.screen.querySelectorAll('.live-tile');
  const hasPic = (tile) => Boolean(tile.querySelector('.live-still') || tile.querySelector('.live-center'));
  assert.equal(hasPic(tiles[0]), true, 'channel row on screen loads picture');
  assert.equal(hasPic(tiles[3]), true, 'channel row one below screen loads picture');
  assert.equal(hasPic(tiles[6]), false, 'channel row two below screen waits');
  assert.equal(hasPic(tiles[9]), false, 'channel row three below screen waits');
  // Scrolling down brings row 3 near first, then one more step brings row 4 near -> pictures load in order.
  tv2.press('ArrowRight', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowDown');
  assert.equal(hasPic(tiles[6]), true, 'channel row 3 picture loads once scrolled within one row of screen');
  assert.equal(hasPic(tiles[9]), false, 'channel row 4 still waits while two rows below screen');
  tv2.press('ArrowDown');
  assert.equal(hasPic(tiles[9]), true, 'channel row 4 picture loads once scrolled near');
});

// 15. Switching from slow uncached list back to cached list & empty mine chips ---

test('switching from a slow uncached list back to a cached list still loads deeper rows, and empty "mine" highlights the fallback chip', async () => {
  svc.state.lineChannels = [...makeSimpleChannels(160, 'NL'), ...makeSimpleChannels(20, 'BE')];
  let releaseBe;
  const beGate = new Promise((r) => { releaseBe = r; });
  svc.state.lineWait = async (q) => { if (q.list === 'BE') await beGate; };

  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const listRow = tv.screen.querySelector('.live-chip-lists');
  listRow.querySelectorAll('.live-chip').find((b) => b.dataset.list === 'be').click();
  await waitMs(20);
  listRow.querySelectorAll('.live-chip').find((b) => b.dataset.list === 'nl').click();
  await waitMs(20);

  const nlLine = lineOf('nl', 'all', 'maple-nora');
  for (let i = 0; i < 18; i++) tv.press('ArrowDown');
  await waitUntil(() => nlLine.at(64) !== null);
  await waitMs(40);
  assert.equal(tv.screen.querySelector('.is-focus').dataset.channel, 'ch-nl-65', 'deeper row fills instead of staying blank');
  assert.equal(tv.screen.querySelector('.is-focus').classList.contains('is-empty-slot'), false);
  releaseBe();

  // Opening empty "mine" highlights the fallback list ("nl") as chosen in the first chip row.
  svc.state.lineWait = null;
  svc.state.lineChannels = null;
  forgetLines();
  const deskSolo = await openApp('/?view=desktop&profile=solo-bram#/live/mine', { storedEntries: deviceEntries('solo') });
  await waitUntil(() => deskSolo.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const currentChip = listRowOf(deskSolo, 'desktop').querySelector('.live-chip.is-current');
  assert.equal(currentChip.dataset.list, 'nl', 'first row of chips shows fallback list as chosen');
  assert.equal(currentChip.getAttribute('aria-pressed'), 'true');
  assert.equal(lineOf('mine', 'all', 'solo-bram').list, 'mine', 'empty "mine" was not cached as nl');
});

// 16. Hidden tab stops requests and refreshes once on return; buffer rows do not renew stills ---

test('nothing is asked while hidden, returning refreshes once when due, and off-screen buffer rows get one picture and no renewals', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    svc.state.lineChannels = makeSimpleChannels(24);
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(60);

    // Row 0..2 (ch-nl-1..12) are visible; row 3 (ch-nl-13..16) is the off-screen buffer row below.
    const onScreen = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-nl-2');
    const buffer = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-nl-13');
    assert.ok(onScreen && buffer);
    const onScreenSrc0 = onScreen.querySelector('.live-still').getAttribute('src');
    const bufferSrc0 = buffer.querySelector('.live-still').getAttribute('src');
    assert.ok(bufferSrc0, 'buffer row gets one initial picture when it comes near');

    // After 60s on screen, visible tile renews while off-screen buffer row gets NO renewals.
    t.mock.timers.tick(60000);
    assert.notEqual(onScreen.querySelectorAll('.live-still').at(-1).getAttribute('src'), onScreenSrc0, 'visible tile renews');
    assert.equal(buffer.querySelectorAll('.live-still').at(-1).getAttribute('src'), bufferSrc0, 'off-screen buffer row does not renew');

    // Moving down so row 3 enters the screen starts renewing row 3 and stops renewing row 0!
    tv.press('ArrowDown', 'ArrowDown'); // focusRow = 2 -> visible rows 1..3, row 0 is now buffer
    const row0Tile = tv.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-nl-2');
    const row0SrcAtLeave = row0Tile.querySelectorAll('.live-still').at(-1).getAttribute('src');
    const row3SrcAtEnter = buffer.querySelectorAll('.live-still').at(-1).getAttribute('src');
    t.mock.timers.tick(30000);
    assert.notEqual(buffer.querySelectorAll('.live-still').at(-1).getAttribute('src'), row3SrcAtEnter, 'row 3 renews once on screen');
    assert.equal(row0Tile.querySelectorAll('.live-still').at(-1).getAttribute('src'), row0SrcAtLeave, 'row 0 stops renewing once off screen');
    tv.press('Escape', 'Escape');

    // On a background tab (desktop stays on #/live when hidden): 10 minutes pass with zero /api/live asks and zero picture renewals.
    forgetLines();
    const desk = await openApp('/?view=desktop&profile=maple-nora#/live');
    await flush(60);
    const deskTile = desk.screen.querySelectorAll('.live-tile').find((n) => n.dataset.channel === 'ch-nl-1');
    document.visibilityState = 'hidden';
    document.fire('visibilitychange');
    svc.state.lineAsks.length = 0;
    const srcWhileHidden = deskTile.querySelectorAll('.live-still').at(-1).getAttribute('src');
    t.mock.timers.tick(10 * 60 * 1000);
    await flush(40);
    assert.equal(svc.state.lineAsks.length, 0, 'no /api/live requests while hidden');
    assert.equal(deskTile.querySelectorAll('.live-still').at(-1).getAttribute('src'), srcWhileHidden, 'no picture renewals while hidden');

    // Returning to visible fires ONE refresh at once because it was due.
    document.visibilityState = 'visible';
    document.fire('visibilitychange');
    await flush(40);
    assert.equal(svc.state.lineAsks.length, 1, 'coming back refreshes once, at once, when due');

    // Hiding briefly when nothing is due and returning asks nothing.
    document.visibilityState = 'hidden';
    document.fire('visibilitychange');
    t.mock.timers.tick(5000);
    document.visibilityState = 'visible';
    document.fire('visibilitychange');
    await flush(30);
    assert.equal(svc.state.lineAsks.length, 1, 'returning when nothing was due asks nothing');
  } finally {
    document.visibilityState = 'visible';
    t.mock.timers.reset();
  }
});

// 17. Logout, 401, imagesChanged keeping place, and health adding "lists" ---

test('logout and 401 clear LiveLine and couch-live-list:*; imagesChanged reloads keeping place; health adding "lists" refreshes open Live TV', async () => {
  // Logout clears cached lines and remembered list.
  svc.state.lineChannels = makeSimpleChannels(10);
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live');
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  desk.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'nl').click();
  await waitMs(20);
  assert.equal(localStorage.getItem('couch-live-list:maple-nora'), 'nl');
  desk.screen.querySelector('.rail-me').click();
  await waitUntil(() => desk.screen.querySelectorAll('button').some((b) => b.textContent.trim() === 'Log out'));
  desk.screen.querySelectorAll('button').find((b) => b.textContent.trim() === 'Log out').click();
  await waitUntil(() => desk.screen.querySelector('.ask'));
  desk.screen.querySelector('.ask').querySelectorAll('button').find((b) => b.textContent.trim() === 'Log out').click();
  await waitUntil(() => desk.screen.querySelector('.connect'));
  assert.equal(lineOf('nl', 'all', 'maple-nora').total, null, 'logout clears cached LiveLines');
  assert.equal(localStorage.getItem('couch-live-list:maple-nora'), null, 'logout clears couch-live-list:*');

  // HTTP 401 forgets cached lines and couch-live-list:* too.
  forgetLines();
  const desk401 = await openApp('/?view=desktop&profile=maple-nora#/live');
  await waitUntil(() => desk401.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  rememberList('nl', 'maple-nora');
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/profiles')) {
      return new Response(JSON.stringify({ error: 'unknown_device' }), { status: 401, headers: { 'content-type': 'application/json' } });
    }
    return origFetch(url, init);
  };
  try {
    await source.profiles();
    await waitUntil(() => desk401.screen.querySelector('.connect'));
    assert.equal(lineOf('nl', 'all', 'maple-nora').total, null, '401 clears cached LiveLines');
    assert.equal(localStorage.getItem('couch-live-list:maple-nora'), null, '401 clears couch-live-list:*');
  } finally {
    globalThis.fetch = origFetch;
  }

  // Changed picture address reloads the lines with the new prefix while keeping list and place.
  forgetLines();
  svc.state.lineChannels = [...makeSimpleChannels(20, 'NL'), ...makeSimpleChannels(40, 'BE')];
  const tvImg = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tvImg.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  tvImg.screen.querySelector('.live-chip-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'be').click();
  await waitUntil(() => tvImg.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel === 'ch-be-1');
  tvImg.press('ArrowDown', 'ArrowDown', 'ArrowDown'); // row 2, ch-be-9 (from list chip -> wall row 0 -> row 1 -> row 2)
  await waitUntil(() => tvImg.screen.querySelector('.is-focus')?.dataset?.channel);
  const stayedChannel = tvImg.screen.querySelector('.is-focus').dataset.channel;
  svc.state.imagesPrefix = '/img/v2/';
  svc.state.lineAsks.length = 0;
  source.reportStalePicture();
  await waitUntil(() => svc.state.lineAsks.some((a) => a.list === 'BE') && lineOf('be', 'all', 'maple-nora').at(0)?.logo?.startsWith('/img/v2/'));
  await waitUntil(() => tvImg.screen.querySelector('.is-focus')?.dataset?.channel === stayedChannel);
  assert.equal(listRowOf(tvImg, 'tv').querySelector('.live-chip.is-current').dataset.list, 'be', 'kept chosen list across imagesChanged');
  assert.equal(tvImg.screen.querySelector('.is-focus').dataset.channel, stayedChannel, 'kept focus place across imagesChanged');

  // Cached health lacking "lists" -> live /api/health adds "lists" -> open Live TV page redraws with lists and shows radio chip.
  forgetLines();
  svc.state.imagesPrefix = IMAGES_PREFIX;
  svc.state.lineChannels = makeLargeChannels(12);
  const token = svc.issueToken('maple');
  const h = { Authorization: `Bearer ${token}` };
  const profRaw = await (await fetch(`${svc.origin}/api/profiles`, { headers: h })).json();
  const langRaw = await (await fetch(`${svc.origin}/api/languages`, { headers: h })).json();
  const healthRaw = await (await fetch(`${svc.origin}/api/health`, { headers: h })).json();
  const oldHealth = { ...healthRaw, can: healthRaw.can.filter((c) => c !== 'lists') };
  svc.state.lineAsks.length = 0;
  const p12 = await openApp('/?view=desktop&profile=maple-nora#/live', {
    storedEntries: [
      ['couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX })],
      ['couch-cache:maple:health', JSON.stringify(oldHealth)],
      ['couch-cache:maple:profiles', JSON.stringify(profRaw)],
      ['couch-cache:maple:languages', JSON.stringify(langRaw)],
    ],
  });
  await waitUntil(() => svc.state.lineAsks.length > 0 && kindRowOf(p12, 'desktop')?.querySelectorAll('.live-chip').some((b) => b.dataset.kind === 'radio'));
  assert.ok(kindRowOf(p12, 'desktop').querySelectorAll('.live-chip').some((b) => b.dataset.kind === 'radio'), 'radio chip appears once health adds lists');
});

// 18. Phone resize, TV waiting mode focus, and empty slot accessibility ---

test('turning a phone fills the screen, TV waiting mode keeps focus on Down, and empty slots match TV vs laptop/phone accessibility', async () => {
  svc.state.lineChannels = makeSimpleChannels(100);
  const phone = await openApp('/?view=phone&profile=maple-nora#/live', { viewW: 844, viewH: 390 });
  await waitUntil(() => phone.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  const rowsInLandscape = phone.screen.querySelectorAll('.channel-row[data-channel]').length;
  globalThis.innerWidth = 390;
  globalThis.innerHeight = 1200;
  phone.screen.querySelector('.phone-page').clientHeight = 1140;
  phone.window.fire('resize');
  await waitMs(20);
  assert.ok(phone.screen.querySelectorAll('.channel-row[data-channel]').length > rowsInLandscape, 'turning phone upright fills the lower half');

  // TV waiting mode keeps focus on chips when pressing Down while an uncached list loads.
  forgetLines();
  svc.state.lineChannels = [...makeSimpleChannels(20, 'NL'), ...makeSimpleChannels(10, 'BE')];
  let releaseBe;
  const beGate = new Promise((r) => { releaseBe = r; });
  svc.state.lineWait = async (q) => { if (q.list === 'BE') await beGate; };
  const tv = await openApp('/?view=tv&profile=maple-nora#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  tv.press('ArrowUp', 'ArrowUp', 'ArrowRight', 'Enter');
  await waitMs(20);
  tv.press('ArrowDown', 'ArrowDown');
  assert.ok(tv.screen.querySelector('.is-focus') !== null, 'TV focus never disappears while waiting for a list');
  assert.equal(tv.screen.querySelector('.is-focus').dataset.list, 'be');
  // Empty slots on TV: aria-hidden="true", NO disabled so the remote can reach places still on their way.
  const tvEmpty = tv.screen.querySelector('.live-tile.is-empty-slot');
  assert.equal(tvEmpty.getAttribute('aria-hidden'), 'true');
  assert.equal(tvEmpty.hasAttribute('disabled'), false, 'TV empty slot stays reachable by remote (no disabled)');
  releaseBe();

  // Laptop & Phone empty slots: aria-hidden="true", tabindex="-1", disabled (not reachable with Tab).
  forgetLines();
  svc.state.lineWait = null;
  svc.state.lineFails = true;
  const deskWait = await openApp('/?view=desktop&profile=maple-milo#/live');
  await waitUntil(() => deskWait.screen.querySelectorAll('button.is-empty-slot').length === 8);
  const deskBtn = deskWait.screen.querySelectorAll('button.is-empty-slot')[0];
  assert.equal(deskBtn.getAttribute('aria-hidden'), 'true');
  assert.equal(deskBtn.getAttribute('tabindex'), '-1');
  assert.equal(deskBtn.hasAttribute('disabled'), true);

  forgetLines();
  const phoneWait = await openApp('/?view=phone&profile=maple-milo#/live');
  await waitUntil(() => phoneWait.screen.querySelectorAll('.channel-row.is-empty-slot').length === 8);
  const phoneBtn = phoneWait.screen.querySelectorAll('.channel-row.is-empty-slot')[0];
  assert.equal(phoneBtn.getAttribute('aria-hidden'), 'true');
  assert.equal(phoneBtn.getAttribute('tabindex'), '-1');
  assert.equal(phoneBtn.hasAttribute('disabled'), true);
});

// 21. A page somebody scrolled on stays put, and what could not be renewed comes as soon as Couch is reachable ---

test('a laptop page scrolled on with the mouse stays where it is when channels come in, also while the channel watched last is still just above', async () => {
  svc.state.lineChannels = makeSimpleChannels(300);
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { viewW: 1280, viewH: 800 });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const scroller = desk.screen.querySelector('.desk-live');
  const first = desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-nl-1');
  first.focus();
  scroller.scrollTop = 620; // the first row is gone from view, its tiles still stand ready above it
  scroller.fire('scroll');
  assert.ok(document.activeElement === first, 'the channel watched last still has the focus');

  await lineOf('nl', 'all', 'maple-nora').renew(0, 60);
  await waitMs(20);
  assert.equal(scroller.scrollTop, 620, 'the page did not jump back up');
  assert.ok(document.activeElement === first);

  // A channel that is in view and gets another place is still followed.
  const inView = desk.screen.querySelectorAll('.live-tile[data-channel]').find((n) => n.dataset.channel === 'ch-nl-13');
  inView.focus();
  const others = makeSimpleChannels(300);
  svc.state.lineChannels = [...others.slice(0, 12), ...others.slice(13, 45), others[12], ...others.slice(45)];
  await lineOf('nl', 'all', 'maple-nora').renew(0, 60);
  await waitUntil(() => document.activeElement?.dataset?.channel === 'ch-nl-13');
  assert.ok(scroller.scrollTop > 620, `the page went along with it (${scroller.scrollTop})`);
});

test('a television that wakes up without a connection asks for what is on as soon as Couch is there again, pictures included', async (t) => {
  svc.state.lineChannels = makeSimpleChannels(12);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  try {
    const tv = await openApp('/?view=tv&profile=maple-nora#/live');
    await flush(60);
    assert.equal(tv.screen.querySelectorAll('.live-tile[data-channel]').length, 12);
    const card = lineOf('nl', 'all', 'maple-nora').at(0);

    // The renewal of every five minutes gets no answer.
    svc.state.lineFails = true;
    const before = svc.state.lineAsks.length;
    t.mock.timers.tick(LIVE_PERIODIC_MS);
    await flush(60);
    assert.equal(svc.state.lineAsks.length, before + 1);
    notePictureGone(card);
    assert.equal(livePicture(card), null, 'nobody asks for its picture for a while');

    svc.state.lineFails = false;
    const pictures = () => tv.screen.querySelectorAll('.live-tile[data-channel]')[0].querySelectorAll('.live-still').length;
    assert.ok(pictures() <= 1);
    tv.window.fire('online');
    await flush(60);
    assert.equal(svc.state.lineAsks.length, before + 2, 'asked again at once, not after five more minutes');
    assert.notEqual(livePicture(card), null, 'its picture is asked for again');

    // Everything is up to date: being reachable is no reason to ask again.
    tv.window.fire('online');
    await flush(40);
    assert.equal(svc.state.lineAsks.length, before + 2);
  } finally {
    svc.state.lineFails = false;
    t.mock.timers.reset();
  }
});

// 22. Who types the name of a channel gets that channel first ---

test('typing the name of a channel puts that channel above the films, a channel that only shows it now stays below them', async () => {
  const names = (list) => list.map((c) => c.name);
  const channel = (name, kind = 'general') => ({ id: name, name, kind });
  const all = [channel('Beacon 1'), channel('Beacon 1 Extra'), channel('Élan'), channel('Harbour Max'), channel('24Harbour'), channel('Lantern 24/7', 'nonstop'), channel('Lantern vs Bear', 'events')];
  assert.deepEqual(names(splitChannels(all, 'beacon').named), ['Beacon 1', 'Beacon 1 Extra']);
  assert.deepEqual(names(splitChannels(all, 'beacon1').named), ['Beacon 1', 'Beacon 1 Extra']);
  assert.deepEqual(names(splitChannels(all, 'BEACON 1 ').named), ['Beacon 1', 'Beacon 1 Extra']);
  assert.deepEqual(names(splitChannels(all, 'elan').named), ['Élan']);
  assert.deepEqual(names(splitChannels(all, 'max').named), [], 'only a word further on');
  assert.deepEqual(names(splitChannels(all, 'bea').named), [], 'half a word');
  assert.deepEqual(names(splitChannels(all, '24').named), [], 'only the beginning of a word');
  assert.deepEqual(names(splitChannels(all, 'lantern').named), [], 'a match and a channel that repeats one series carry the name of something else');
  assert.equal(splitChannels(all, 'lantern').others.length, all.length);
  assert.deepEqual(splitChannels(all, '').named, []);

  const titles = Object.fromEntries([1, 2, 3, 4].map((i) => [`movie-${i}00${i}`, { kind: 'movie', name: `Film ${i}`, year: 2024, art: { kind: 'text' } }]));
  svc.state.searchBuilder = () => ({ titles, rows: [{ id: 'results', name: 'Results', titles: Object.keys(titles) }], words: [], is_complete: true });
  const isShown = (node) => { for (let n = node; n; n = n.parentNode) if (n.hidden) return false; return true; };
  const headings = (page) => page.screen.querySelectorAll('h2').filter(isShown).map((h) => h.textContent);
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const [typed, wanted] of [['beacon', ['Live TV', 'Results']], ['cup final', ['Results', 'On TV now']]]) {
      store.query = '';
      const page = await openApp(`/?view=${view}&profile=maple-nora#/search`);
      const box = view === 'tv' ? '.tv-field-input' : '.search-input';
      await waitUntil(() => page.screen.querySelector(box));
      const input = page.screen.querySelector(box);
      input.value = typed;
      input.fire('input');
      await waitUntil(() => headings(page).length === 2);
      assert.deepEqual(headings(page), wanted, `${view}: ${typed}`);
    }
  }
});

// The last one: going Home at its end sets questions out that would answer into the next check.
test('on a TV a channel is there at once: no copy of the page before fades out over it, as it does for other pages', async () => {
  svc.state.lineChannels = null;
  const fakePlayer = {
    platform: 'tizen',
    canPlayLive: () => true,
    load() {},
    stop() {},
    play() {},
    pause() {},
    on() {},
    off() {},
    state: () => ({ state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] }),
  };
  const tv = await openApp('/?view=tv&motion=full&profile=maple-nora#/live', { couchPlayer: fakePlayer });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const view = tv.screen.querySelector('.tv');
  const box = () => ({ left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 });
  let copies = 0;
  view.getBoundingClientRect = box;
  view.cloneNode = () => {
    copies += 1;
    const copy = document.createElement('div');
    copy.getBoundingClientRect = box;
    return copy;
  };

  tv.press('2');
  await waitUntil(() => tv.screen.querySelector('.live-number-name').textContent === 'Ink Network');
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.player.is-live'));
  assert.equal(copies, 0, 'the channel cuts in');
  assert.equal(tv.screen.querySelector('.live-number-big').textContent, '2');

  tv.press('Escape');
  await waitUntil(() => tv.screen.querySelector('.live-window'));
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  copies = 0;
  tv.press('Escape', 'Escape');
  await waitUntil(() => !tv.screen.querySelector('.live-window'));
  assert.equal(copies, 1, 'another page fades');
});
