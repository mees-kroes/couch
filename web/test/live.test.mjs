// Live TV across TV, desktop and phone: cleaning, deduplication, rows, takeover, watching, menus, countries and search.
import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { CHANNELS } from '../site/data/channels.js';
import { PROFILES } from '../site/data/profiles.js';
import { enableDemo } from '../site/js/demo.js';
import { nowNext } from '../site/js/library.js';
import { LIVE_KINDS, allChannels, channelById, cleanChannelName, dedupeChannels, parseGroup, searchChannels } from '../site/js/live.js';
import { forgetLines, forgetMine, lineOf } from '../site/js/live-data.js';
import { parse } from '../site/js/routes.js';
import { store } from '../site/js/store.js';

enableDemo();

let run = 0;
const savedState = new Map(PROFILES.map((p) => [p.id, {
  savedChannels: [...(p.savedChannels ?? [])],
  watchedChannels: [...(p.watchedChannels ?? [])],
}]));
function fresh() {
  for (const [id, data] of savedState) {
    const person = store.person(id);
    person.savedChannels = [...data.savedChannels];
    person.watchedChannels = new Map(data.watchedChannels);
  }
  forgetLines();
  forgetMine();
  Object.assign(store, { query: '', genre: null, settings: null });
}
afterEach(fresh);

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

async function start(url, options = {}) {
  const [path, hash = ''] = url.split('#');
  const withDemo = /[?&]demo=/.test(path) ? path : `${path}${path.includes('?') ? '&' : '?'}demo=1`;
  const page = install({ ...options, url: `${withDemo}${/[?&]find=/.test(withDemo) ? '' : '&find=0'}#${hash}` });
  Object.assign(store, { query: '', genre: null });
  await import(`../site/js/main.js?live=${run++}`);
  return page;
}
const timed = (url, body) => async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  await body(await start(url), (ms) => t.mock.timers.tick(ms));
};
const waitMs = (ms = 10) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(10);
  }
  throw new Error('Timed out waiting for condition');
}
async function flush(n = 8) {
  for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r));
}
const focused = (page) => page.screen.querySelector('.is-focus');
const heading = (page) => { let n = focused(page); while (n && !n.classList.contains('row')) n = n.parentNode; return n?.querySelector('h2')?.textContent; };

test('group names are cleaned and mapped to known kinds', () => {
  assert.deepEqual(parseGroup('NL| SPORT HD/4K'), { country: 'nl', kind: 'sport', clean: 'Sport' });
  assert.deepEqual(parseGroup('NL | FILMS & SERIES HD/4K'), { country: 'nl', kind: 'movies', clean: 'Films & series' });
  assert.deepEqual(parseGroup('BE: GENERAL 4K'), { country: 'be', kind: 'general', clean: 'General' });
  assert.deepEqual(parseGroup('DE - DOCUMENTARIES FHD/HEVC'), { country: 'de', kind: 'documentaries', clean: 'Documentaries' });
  assert.deepEqual(parseGroup('NL| REGIONAL'), { country: 'nl', kind: 'regional', clean: 'Regional' });
  assert.equal(cleanChannelName('NL| Open Field Sport 4K'), 'Open Field Sport');
  assert.equal(cleanChannelName('Harbour One HD'), 'Harbour One');
});

test('sample channels: ~40 unique channels, all with a logo, two other countries, some without a guide, one that fails, doubles shown once', () => {
  const unique = allChannels();
  assert.ok(CHANNELS.length > unique.length, 'raw data contains duplicate entries');
  assert.ok(unique.length >= 35 && unique.length <= 45, `got ${unique.length} unique channels`);
  assert.equal(new Set(unique.map((c) => `${c.country}:${cleanChannelName(c.name).toLowerCase()}`)).size, unique.length);
  assert.ok(unique.every((c) => c.mark && c.color && c.name));
  assert.equal(new Set(unique.map((c) => c.country)).size, 3);
  const withoutGuide = unique.filter((c) => !c.shows.length);
  const withGuide = unique.filter((c) => c.shows.length > 0);
  assert.ok(withoutGuide.length >= 8 && withGuide.length >= 20);
  assert.equal(unique.filter((c) => c.fails).length, 1);

  // Deduplication prefers the copy that has a guide even when the unguided raw entry comes first.
  const openField = channelById('open-field-raw');
  assert.equal(openField.id, 'open-field');
  assert.ok(openField.shows.length > 0);
  const custom = dedupeChannels([
    { id: 'a-raw', name: 'Test One RAW', mark: 'T1', group: 'NL| GENERAL RAW', shows: [] },
    { id: 'a-hd', name: 'Test One HD', mark: 'T1', group: 'NL| GENERAL HD', shows: [['Show', 60]] },
  ]);
  assert.equal(custom.length, 1);
  assert.equal(custom[0].id, 'a-hd');
});

test('Live TV lines: Your channels hidden when empty, all 8 kinds in order, other countries listed', async () => {
  store.profileId = 'alex';
  const alexLine = lineOf('nl', 'all', 'alex');
  await alexLine.open();
  assert.equal(alexLine.lists[0].list, 'mine');
  assert.equal(alexLine.lists[1].list, 'nl');
  assert.ok(alexLine.lists.some((l) => l.list === 'be'));
  assert.ok(alexLine.lists.some((l) => l.list === 'de'));
  assert.deepEqual(
    alexLine.kinds.map((k) => k.kind),
    ['all', ...LIVE_KINDS],
  );

  store.profileId = 'robin';
  const robinLine = lineOf('nl', 'all', 'robin');
  await robinLine.open();
  assert.equal(robinLine.lists[0].list, 'nl', 'Your channels is hidden when empty');
});

test('TV and desktop Live TV show two chip rows and tiles with and without guide', async () => {
  for (const view of ['tv', 'desktop']) {
    const page = await start(`http://127.0.0.1/?view=${view}&profile=alex#/live`);
    await waitUntil(() => page.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
    const listRow = page.screen.querySelector(view === 'tv' ? '.live-chip-lists' : '.live-chips-lists');
    const kindRow = page.screen.querySelector(view === 'tv' ? '.live-chip-kinds' : '.live-chips-kinds');
    assert.deepEqual(listRow.querySelectorAll('.live-chip').map((b) => b.dataset.list), ['mine', 'nl', 'be', 'de'], view);
    assert.deepEqual(kindRow.querySelectorAll('.live-chip').map((b) => b.dataset.kind), ['all', ...LIVE_KINDS], view);

    // No takeover stage.
    assert.equal(page.screen.querySelector('.stage-text'), null, `${view}: no takeover stage`);

    // Tiles with a guide have number + name, programme line (no times) and progress bar inside .live-face; without a guide only line 1.
    const allCards = page.screen.querySelectorAll('.live-tile[data-channel]');
    const guided = allCards.find((c) => !c.classList.contains('is-no-guide'));
    assert.ok(guided.querySelector('.live-num') && guided.querySelector('.live-name') && guided.querySelector('.live-sub') && guided.querySelector('.live-face').querySelector('.bar'), view);
    assert.doesNotMatch(guided.querySelector('.live-sub').textContent, /\d{2}:\d{2}\s*-\s*\d{2}:\d{2}/, view);
    const bare = allCards.find((c) => c.classList.contains('is-no-guide'));
    if (bare) {
      assert.ok(!bare.querySelector('.bar') && !bare.querySelector('.live-sub'), view);
      assert.equal(bare.querySelector('.live-name').textContent, channelById(bare.dataset.channel).name);
    }

    // English text never says "film".
    for (const n of page.screen.querySelectorAll('h1, h2, button, p')) {
      assert.doesNotMatch(n.textContent, /\bfilms?\b/i, `${view}: ${n.textContent}`);
    }

    // Robin sees no "Your channels" chip.
    const robinPage = await start(`http://127.0.0.1/?view=${view}&profile=robin#/live`);
    await waitUntil(() => robinPage.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
    const robinLists = robinPage.screen.querySelector(view === 'tv' ? '.live-chip-lists' : '.live-chips-lists');
    assert.equal(robinLists.querySelector('.live-chip').dataset.list, 'nl', view);
  }
});

test('TV and desktop: choosing another country via list chip switches in place without pushing history', async () => {
  assert.deepEqual(parse('#/live/be'), { name: 'live', list: 'be', kind: 'all' });
  assert.deepEqual(parse('#/live/be/sport'), { name: 'live', list: 'be', kind: 'sport' });
  assert.equal(parse('#/live/notalist'), null);

  // TV: Up from wall -> kinds -> lists, Right to Belgium, OK chooses without changing URL.
  const tv = await start('http://127.0.0.1/?view=tv&profile=robin#/live');
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  const hashBefore = location.hash;
  tv.press('ArrowUp', 'ArrowUp');
  assert.equal(focused(tv).dataset.list, 'nl');
  tv.press('ArrowRight', 'Enter');
  await waitUntil(() => tv.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel === 'scheldt-one');
  assert.equal(tv.screen.querySelector('.live-chip-lists').querySelector('.live-chip.is-current').dataset.list, 'be');
  assert.equal(location.hash, hashBefore, 'URL unchanged');
  assert.equal(tv.screen.querySelector('.live-tile[data-channel]').dataset.channel, 'scheldt-one');

  // Desktop: click Belgium chip, switches in place.
  const desk = await start('http://127.0.0.1/?view=desktop&profile=robin#/live');
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  const beChip = desk.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'be');
  beChip.click();
  await waitUntil(() => desk.screen.querySelector('.live-tile[data-channel]')?.dataset?.channel === 'scheldt-one');
  assert.equal(desk.screen.querySelector('.live-chips-lists').querySelector('.live-chip.is-current').dataset.list, 'be');
});

test('TV: OK plays at once, up and down change channel, small bar hides, Back returns to same card, failing channel says so in one line', timed('http://127.0.0.1/?view=tv&profile=alex#/live', async (page, wait) => {
  // Up to the kinds, right to Sport, down to its channels -> Track Two is the second one.
  await flush();
  page.press('ArrowUp');
  for (let i = 0; i < 10 && focused(page).dataset.kind !== 'sport'; i++) page.press('ArrowRight');
  page.press('ArrowDown');
  await flush();
  page.press('ArrowRight');
  assert.equal(focused(page).dataset.channel, 'track-two');

  // OK plays at once: no time line, no quality or language menus.
  page.press('Enter');
  for (let i = 0; i < 5; i++) await Promise.resolve();
  const player = page.screen.querySelector('.player.is-live');
  const liveBar = () => player.querySelector('.live-bar');
  assert.ok(player);
  assert.equal(player.querySelector('.player-line'), null, 'no time line');
  assert.equal(player.querySelector('.player-quality'), null, 'no quality menu');
  assert.equal(player.querySelector('.player-languages'), null, 'no language menu');
  assert.equal(liveBar().querySelector('h1').textContent, 'Track Two');
  assert.ok(liveBar().querySelector('.ch-logo'));
  assert.ok(liveBar().querySelector('.live-bar-now').textContent.length > 0);
  assert.ok(!player.classList.contains('is-bar-hidden'));

  // Bar leaves 4 s after the video moves (600 ms in demo mode); left or right brings it back. OK opens the list alone, Back closes it.
  wait(600);
  wait(4000);
  assert.ok(player.classList.contains('is-bar-hidden'));
  page.press('ArrowRight');
  assert.ok(!player.classList.contains('is-bar-hidden'), 'right tells what is on');
  wait(4000);
  assert.ok(player.classList.contains('is-bar-hidden'));
  page.press('Enter');
  assert.ok(player.querySelector('.live-list'), 'OK opens the channel list on TV');
  assert.ok(player.classList.contains('is-bar-hidden'), 'without the bar under it');
  page.press('Escape');
  assert.equal(player.querySelector('.live-list'), null);
  assert.equal(liveBar().querySelector('h1').textContent, 'Track Two');

  // Up changes channel to next (Velodrome Live, no guide -> middle part hidden), Up again to Canal Sport (fails).
  page.press('ArrowUp');
  assert.equal(liveBar().querySelector('h1').textContent, 'Velodrome Live');
  assert.equal(liveBar().querySelector('.live-bar-mid').hidden, true, 'no guide hides the middle part');
  assert.equal(player.querySelector('.live-error').hidden, true);

  page.press('ArrowUp');
  assert.equal(liveBar().querySelector('h1').textContent, 'Canal Sport');
  assert.equal(player.querySelector('.live-error').hidden, false);
  assert.equal(player.querySelector('.live-error').textContent, 'This channel isn’t playing right now.');
  wait(5000);
  assert.ok(!player.classList.contains('is-bar-hidden'), 'failing channel keeps its bar visible');

  // Down goes back to Velodrome Live and clears the error.
  page.press('ArrowDown');
  assert.equal(liveBar().querySelector('h1').textContent, 'Velodrome Live');
  assert.equal(player.querySelector('.live-error').hidden, true);

  // Back stands on the channel that was on last, still among the sports.
  page.press('Escape');
  await flush();
  assert.equal(page.screen.querySelector('.player'), null);
  assert.equal(page.screen.querySelector('.live-chip-kinds').querySelector('.live-chip.is-current').dataset.kind, 'sport');
  assert.equal(focused(page).querySelector('.live-name').textContent, 'Velodrome Live');
}));

test('TV and desktop: card menu saves and removes a channel from Your channels', timed('http://127.0.0.1/?view=tv&profile=robin#/live', async (page, wait) => {
  await flush();
  const hasMine = (p, sel) => p.screen.querySelector(sel).querySelectorAll('.live-chip').some((b) => b.dataset.list === 'mine');
  // Robin starts without Your channels chip. Hold OK on Harbour One to save it.
  assert.equal(focused(page).dataset.channel, 'harbour-one');
  assert.equal(hasMine(page, '.live-chip-lists'), false);
  page.down('Enter');
  wait(500);
  page.up('Enter');
  assert.equal(focused(page).textContent, 'Watch');
  page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Save channel');
  page.press('Enter');
  await flush();
  assert.ok(store.isChannelSaved('harbour-one'));
  assert.equal(hasMine(page, '.live-chip-lists'), true, 'Your channels chip appears');

  // Unsave it via Hold OK -> Your channels chip hides again.
  page.down('Enter');
  wait(500);
  page.up('Enter');
  page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Remove from Your channels');
  page.press('Enter');
  await flush();
  assert.equal(store.isChannelSaved('harbour-one'), false);
  assert.equal(hasMine(page, '.live-chip-lists'), false, 'Your channels hides again when empty');

  // Desktop: card three-dots menu and contextmenu save/unsave a channel.
  const desk = await start('http://127.0.0.1/?view=desktop&profile=robin#/live');
  await flush();
  const box = desk.screen.querySelector('.card-box');
  box.querySelector('.card-dots').click();
  const saveBtn = desk.screen.querySelector('.ask-buttons').querySelectorAll('button')[1];
  assert.equal(saveBtn.textContent, 'Save channel');
  saveBtn.click();
  await flush();
  assert.equal(hasMine(desk, '.live-chips-lists'), true);
  desk.screen.querySelector('.live-tile[data-channel]').fire('contextmenu');
  desk.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
  await flush();
  assert.equal(hasMine(desk, '.live-chips-lists'), false);
}));

test('watching a channel for 10 seconds adds it to Your channels, and Back still lands on the channel', timed('http://127.0.0.1/?view=tv&profile=robin#/live', async (page, wait) => {
  await flush();
  page.press('ArrowRight');
  const id = focused(page).dataset.channel;
  page.press('Enter');
  for (let i = 0; i < 12; i++) wait(1000);
  page.press('Escape');
  await flush();
  assert.equal(page.screen.querySelector('.live-chip-lists').querySelector('.live-chip').textContent, 'Your channels');
  assert.equal(focused(page).dataset.channel, id, 'stands on the same channel although a list came in front');
}));

test('Phone Live TV: two rows of chips, 96px rows with picture, programme and progress, menu saves, list chip switches country', async () => {
  const robin = await start('http://127.0.0.1/?view=phone&profile=robin#/live');
  await waitUntil(() => robin.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  const listRow = robin.screen.querySelector('.live-chips-lists');
  const kindRow = robin.screen.querySelector('.live-chips-kinds');
  assert.deepEqual(listRow.querySelectorAll('.live-chip').map((c) => c.dataset.list), ['nl', 'be', 'de']);
  assert.deepEqual(kindRow.querySelectorAll('.live-chip').map((c) => c.dataset.kind), ['all', ...LIVE_KINDS]);
  assert.equal(listRow.querySelector('.live-chip.is-current').dataset.list, 'nl');
  assert.equal(kindRow.querySelector('.live-chip.is-current').dataset.kind, 'all');
  const firstRow = robin.screen.querySelector('.channel-row');
  assert.ok(firstRow.querySelector('.channel-pic'));
  assert.ok(firstRow.querySelector('.channel-now'));
  assert.ok(firstRow.querySelector('.bar'));

  // Tap Sport chip -> shows Sport channels, tap first channel -> plays at once, Back keeps Sport chip selected.
  kindRow.querySelectorAll('.live-chip').find((b) => b.dataset.kind === 'sport').click();
  await waitUntil(() => robin.screen.querySelector('.channel-row')?.dataset?.channel === 'open-field');
  assert.equal(kindRow.querySelector('.live-chip.is-current').dataset.kind, 'sport');
  assert.equal(robin.screen.querySelector('.channel-row').querySelector('.channel-name').textContent, 'Open Field Sport');
  robin.screen.querySelector('.channel-row').click();
  assert.ok(robin.screen.querySelector('.player.is-live'));
  robin.press('Escape');
  await waitUntil(() => robin.screen.querySelector('.live-chips-kinds').querySelector('.live-chip.is-current')?.dataset?.kind === 'sport');

  // Menu saves a channel -> Your channels chip appears.
  robin.screen.querySelector('.channel-menu').click();
  robin.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
  await waitUntil(() => robin.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').some((b) => b.dataset.list === 'mine'));

  // Tap Belgium list chip -> switches to Belgium channels, resets kind to all.
  robin.screen.querySelector('.live-chips-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'be').click();
  await waitUntil(() => robin.screen.querySelector('.channel-row')?.dataset?.channel === 'scheldt-one');
  assert.equal(robin.screen.querySelector('.live-chips-lists').querySelector('.live-chip.is-current').dataset.list, 'be');
  assert.ok(robin.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
});

test('Search finds channels in TV, desktop and phone, and plays them at once', async () => {
  assert.ok(searchChannels('harbour').some((c) => c.id === 'harbour-one'));
  assert.ok(searchChannels('sport').length >= 4);
  assert.equal(searchChannels('zzzz').length, 0);

  // TV search: "harbour" finds both titles (David Harbour) and a channel of that name (Harbour One), which stands first.
  const tv = await start('http://127.0.0.1/?view=tv&profile=alex#/search');
  const tvInput = tv.screen.querySelector('.tv-field-input');
  tvInput.value = 'harbour';
  tvInput.fire('input');
  tv.press('ArrowRight');
  assert.equal(heading(tv), 'Live TV');
  assert.equal(focused(tv).dataset.channel, 'harbour-one');
  tv.press('Enter');
  assert.equal(tv.screen.querySelector('.player.is-live').querySelector('.live-bar').querySelector('h1').textContent, 'Harbour One');

  // TV search: channel-only query ("northlight").
  const tvOnly = await start('http://127.0.0.1/?view=tv&profile=alex#/search');
  const tvOnlyInput = tvOnly.screen.querySelector('.tv-field-input');
  tvOnlyInput.value = 'northlight';
  tvOnlyInput.fire('input');
  tvOnly.press('ArrowRight');
  assert.equal(heading(tvOnly), 'Live TV');
  assert.equal(focused(tvOnly).dataset.channel, 'northlight');

  // Desktop & Phone search
  for (const view of ['desktop', 'phone']) {
    const page = await start(`http://127.0.0.1/?view=${view}&profile=alex#/search`);
    const input = page.screen.querySelector('.search-input');
    input.value = 'northlight';
    input.fire('input');
    const liveSection = page.screen.querySelector('.search-live');
    assert.equal(liveSection.hidden, false, view);
    const first = liveSection.querySelector(view === 'phone' ? '.channel-row' : '.ch-card');
    assert.ok(first, view);
    first.click();
    assert.ok(page.screen.querySelector('.player.is-live'), view);
  }
});
