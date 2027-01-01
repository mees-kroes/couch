import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CATALOG } from '../site/data/catalog.js';
import { CHANNELS } from '../site/data/channels.js';
import { FEATURED } from '../site/data/featured.js';
import { phoneItems, railItems } from '../site/js/nav.js';
import { PROFILES } from '../site/data/profiles.js';
import { DEEPER_ROWS } from '../site/data/rows.js';
import { enableDemo } from '../site/js/demo.js';
import { costLine, episode, deeperRows, firstRows, genreTiles, lookFor, nextEpisode, nowNext, picks, playTarget, quietLine, ratingOf, search, title } from '../site/js/library.js';

enableDemo();

const progressOf = (p) => new Map(p.continue.map(({ id, ...rest }) => [id, rest]));
const film = { kind: 'movie', runtime: 166 };
const series = (...lengths) => ({
  kind: 'series',
  seasons: lengths.map((count, i) => ({ n: i + 1, episodes: Array.from({ length: count }, (_, k) => ({ n: k + 1, name: `E${k + 1}`, runtime: 55 + k })) })),
});

test('info line: film', () => {
  assert.deepEqual(costLine(film), ['2h 46m']);
  assert.deepEqual(costLine({ kind: 'movie', runtime: 60 }, { at: 0.2 }), ['48 min left']);
  assert.deepEqual(costLine(film, { at: 0.5 }), ['1h 23m left']);
});

test('info line: series not started', () => {
  assert.deepEqual(costLine(series(8)), ['55m an episode', '8 episodes']);
  assert.deepEqual(costLine(series(8, 8, 8)), ['55m an episode', '3 seasons']);
});

test('info line: series started, and the last episode', () => {
  assert.deepEqual(costLine(series(8, 8), { s: 2, e: 4, at: 0.1 }), ['58m', '5 episodes left']);
  assert.deepEqual(costLine(series(8, 8), { s: 2, e: 8, at: 0.1 }), ['1h 2m', 'last episode of the season']);
});

test('info line: a missing runtime is left out', () => {
  const s = series(8);
  s.seasons[0].episodes[0].runtime = null;
  assert.deepEqual(costLine({ kind: 'movie', runtime: null }), []);
  assert.deepEqual(costLine({ kind: 'movie', runtime: null }, { at: 0.5 }), []);
  assert.deepEqual(costLine(s), ['8 episodes']);
  assert.deepEqual(costLine(s, { s: 1, e: 1, at: 0.5 }), ['8 episodes left']);
});

test('main button: same shape, other words', () => {
  assert.equal(playTarget(film).label, 'Play');
  assert.equal(playTarget(film, { at: 0.5 }).label, 'Resume');
  assert.deepEqual(playTarget(series(8)), { label: 'Play S1 E1', note: 'E1', s: 1, e: 1 });
  assert.equal(playTarget(series(8, 8), { s: 2, e: 4, at: 0 }).label, 'Continue S2 E4');
});

const rowsOf = (p) => [...firstRows(p, progressOf(p)), ...deeperRows(p, progressOf(p))];

test('the main page starts with the same rows for everyone, in the agreed order', () => {
  for (const p of PROFILES) {
    const names = firstRows(p, progressOf(p)).map((r) => r.name);
    const picks = ['Movies for you', 'Series for you', 'All-time greats, for you'];
    assert.deepEqual(names, p.continue.length ? ['Continue watching', ...picks] : picks);
  }
  assert.ok(PROFILES.some((p) => p.continue.length === 0));
});

test('rows differ per profile, are complete, and end', () => {
  const all = PROFILES.map((p) => rowsOf(p).map((r) => [r.name, r.items.map((t) => t.id)]));
  for (let i = 0; i < all.length; i++) for (let k = i + 1; k < all.length; k++) assert.notDeepEqual(all[i], all[k]);
  for (const p of PROFILES) {
    const rows = deeperRows(p, progressOf(p));
    assert.equal(rows.length, DEEPER_ROWS[p.id].length, `${p.id} lost a row`);
    assert.equal(new Set(rows.map((r) => r.id)).size, rows.length);
    for (const row of rowsOf(p)) {
      assert.ok(row.watching || row.items.length >= 5, row.name);
      assert.equal(new Set(row.items).size, row.items.length);
    }
    for (const name of ['We think you’ll like', 'Trending in the Netherlands', 'Best rated right now', 'A movie for tonight']) assert.ok(rows.some((r) => r.name === name), name);
    assert.ok(rows.some((r) => r.name.startsWith('Because you watched ')) && rows.some((r) => r.name.startsWith('Because you like ')));
  }
});

test('rows mix films and series unless their name says otherwise', () => {
  const only = { 'Movies for you': 'movie', 'Series for you': 'series', 'A movie for tonight': 'movie' };
  for (const p of PROFILES) {
    for (const row of rowsOf(p)) {
      const kinds = new Set(row.items.map((t) => t.kind));
      if (only[row.name]) assert.deepEqual([...kinds], [only[row.name]], row.name);
      else assert.equal(kinds.size, 2, `${p.id}: ${row.name}`);
    }
  }
});

test('the menu stands still in fixed order and hides Live TV without channels', () => {
  assert.deepEqual(railItems('home', { liveTv: true }).map((i) => i.id), ['me', 'home', 'search', 'pick', 'saved', 'live', 'history']);
  assert.deepEqual(railItems('home', { liveTv: false }).map((i) => i.id), ['me', 'home', 'search', 'pick', 'saved', 'history']);
  assert.deepEqual(railItems('saved', { liveTv: true }).map((i) => i.id), ['me', 'home', 'search', 'pick', 'saved', 'live', 'history']);
  assert.deepEqual(phoneItems('home', { liveTv: true }).map((i) => i.id), ['home', 'search', 'saved', 'live', 'me']);
  assert.deepEqual(phoneItems('home', { liveTv: false }).map((i) => i.id), ['home', 'search', 'saved', 'me']);
});

test('sample data only names titles and episodes that exist', () => {
  for (const p of PROFILES) {
    for (const id of [...p.saved, ...p.forYou, ...DEEPER_ROWS[p.id].map((r) => r.id).filter(Boolean)]) assert.ok(title(id), id);
    for (const c of p.continue) assert.ok(title(c.id).kind === 'movie' || episode(title(c.id), c.s, c.e), c.id);
  }
  for (const id of Object.values(FEATURED).flat()) assert.ok(title(id), id);
  for (const t of CATALOG) for (const id of t.similar) assert.ok(title(id), id);
});

test('search finds films, series, people and accents', () => {
  assert.equal(search('orbital')[0].id, 'orbital-horizon');
  assert.equal(search('epoque')[0].id, 'epoque-of-light');
  assert.ok(search('goralczyk').some((t) => t.id === 'spring'));
  assert.deepEqual(search('  '), []);
  assert.deepEqual(search('zzzz'), []);
  assert.ok(genreTiles().length >= 6);
  for (const tile of genreTiles()) assert.ok(tile.count >= 4, tile.name);
});

test('every channel with a guide has a now and a next at any minute, and one without returns null', () => {
  for (const c of CHANNELS) {
    if (!c.shows.length) {
      assert.equal(nowNext(c, new Date(2026, 0, 1, 12, 0)), null, c.id);
      continue;
    }
    for (let m = 0; m < 1440; m += 7) {
      const p = nowNext(c, new Date(2026, 0, 1, Math.floor(m / 60), m % 60));
      assert.ok(p.now && p.next && p.done >= 0 && p.done < 1, `${c.id} ${m}`);
    }
  }
});

test('the next episode crosses seasons and stops at the last one', () => {
  assert.deepEqual(nextEpisode({ id: 'epoque-of-light', s: 1, e: 2 }), { name: 'play', id: 'epoque-of-light', s: 1, e: 3 });
  assert.deepEqual(nextEpisode({ id: 'epoque-of-light', s: 1, e: 4 }), { name: 'play', id: 'epoque-of-light', s: 2, e: 1 });
  assert.equal(nextEpisode({ id: 'epoque-of-light', s: 2, e: 4 }), null);
  assert.equal(nextEpisode({ id: 'spring' }), null);
});

test('the quiet line drops names and never cuts one', () => {
  for (const t of CATALOG) {
    const line = quietLine(t);
    assert.ok(line.length <= 60 && line.startsWith(t.year) && line.includes(t.genres.join(', ')), line);
    for (const name of (line.split(' · ')[2] ?? '').split(', ').filter(Boolean)) assert.ok(t.cast.includes(name), name);
  }
});

test('Pick for me takes from every row of the person, once each, and never something started', () => {
  for (const p of PROFILES) {
    const progress = progressOf(p);
    const list = picks(p, progress);
    assert.ok(list.length >= 20, p.id);
    assert.equal(new Set(list).size, list.length);
    assert.ok(list.every((t) => !progress.has(t.id)));
    for (const row of rowsOf(p)) assert.ok(row.watching || row.items.some((t) => list.includes(t)), row.name);
  }
});

test('search needs two letters', () => {
  assert.deepEqual(['', ' ', 'd', ' d ', 'du', ' up '].map(lookFor), ['', '', '', '', 'du', 'up']);
});

test('the rating is half of the score of IMDb with one decimal, and halves go up', () => {
  const rated = (score, votes = 5000) => ratingOf({ imdb: { score, votes } });
  for (const [score, text] of [[8.6, '4.3'], [8, '4.0'], [8.1, '4.1'], [8.3, '4.2'], [8.5, '4.3'], [6.7, '3.4'], [10, '5.0'], [1, '0.5']]) assert.equal(rated(score), text);
  assert.equal(rated(9.1, 999), null);
  assert.equal(rated(9.1, 1000), '4.6');
  assert.equal(ratingOf({ imdb: null }), null);
  assert.equal(ratingOf({}), null);
});
