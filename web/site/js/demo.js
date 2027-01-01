// The second source: the local sample catalogue, profiles, channels and preview bar.
// Used only when ?demo=1 is in the address (or by demo unit tests).
import { CATALOG } from '../data/catalog.js';
import { CHANNELS } from '../data/channels.js';
import { CREDITS } from '../data/credits.js';
import { FEATURED } from '../data/featured.js';
import { CUES, originalOf, subtitleFiles, videoFiles } from '../data/files.js';
import { HOUSEHOLDS } from '../data/households.js';
import { partsIn } from '../data/parts.js';
import { PROFILES } from '../data/profiles.js';
import { COUNTRY, DEEPER_ROWS, FIRST_ROWS } from '../data/rows.js';
import { TONGUES } from '../data/tongues.js';
import { tr } from './language.js';
import { setTongues } from './options.js';
import { genreName, useSource } from './source.js';
import { store } from './store.js';

const byId = new Map(CATALOG.map((t) => [t.id, t]));
// Trailers come from YouTube, so the sample has none either, unless the address says &trailers=on.
const trailerOf = new Map(CATALOG.map((t) => [t.id, t.trailer]));
const indexByTitle = new Map(CATALOG.map((t, i) => [t, i]));
const titleById = (id) => byId.get(id);
const titlesById = (ids) => ids.map(titleById).filter(Boolean);
const householdById = (id) => HOUSEHOLDS.find((h) => h.id === id) || null;
const profileById = (id) => PROFILES.find((p) => p.id === id);

const TILES = ['Sci-fi', 'Documentary', 'Adventure', 'Animation', 'Comedy', 'Drama', 'Family', 'Mystery', 'Fantasy'];
const ROW_MIN = 4;
const ROW_MAX = 12;
const GREATS = 18;
const RECENT_YEAR = 2022;
const EVENING = 135; // minutes
const GENRE_TILES = 9;
const SETTINGS_KEY = 'couch-preview-settings';

const liking = (p, t) => p.taste.reduce((sum, genre, i) => sum + (t.genres.includes(genre) ? p.taste.length - i : 0), 0);
const byTaste = (p, list) => [...list].sort((a, b) => liking(p, b) - liking(p, a) || b.rating - a.rating);
const by = (key) => [...CATALOG].sort((a, b) => b[key] - a[key]);
const without = (list, ids) => list.filter((t) => !ids.has(t.id));

function picked(p, kind, watching) {
  const own = titlesById(p.forYou);
  const rest = byTaste(p, CATALOG).filter((t) => !own.includes(t) && liking(p, t) > 0);
  return without([...own, ...rest].filter((t) => t.kind === kind), watching);
}

const BUILD = {
  continue: (p, row, watching) => ({ name: tr('row.continue'), watching: true, items: [...watching].map(titleById).filter(Boolean) }),
  movies: (p, row, watching) => ({ name: tr('row.movies'), items: picked(p, 'movie', watching) }),
  series: (p, row, watching) => ({ name: tr('row.series'), items: picked(p, 'series', watching) }),
  greats: (p) => ({ name: tr('row.greats'), items: byTaste(p, by('rating').slice(0, GREATS)) }),
  like: (p, row, watching) => ({ name: tr('row.like'), items: without(byTaste(p, CATALOG), new Set([...watching, ...p.forYou])) }),
  because: (p, { id }) => ({ name: tr('row.watched', { title: titleById(id).name }), items: titlesById(titleById(id).similar) }),
  genre: (p, { genre, also, people }, watching) => {
    const fit = (t) => (t.genres.includes(genre) ? 4 : 0) + also.filter((g) => t.genres.includes(g)).length + 2 * people.filter((n) => t.cast.includes(n)).length;
    return { name: tr(`like.${genre}`), items: without(CATALOG, watching).filter((t) => fit(t) > 1).sort((a, b) => fit(b) - fit(a)) };
  },
  trending: () => ({ name: tr('row.trending', { country: tr(`country.${COUNTRY}`) }), items: by('popularity') }),
  best: () => ({ name: tr('row.best'), items: by('rating').filter((t) => Number(t.lastYear ?? t.year) >= RECENT_YEAR) }),
  tonight: (p) => ({ name: tr('row.tonight'), items: byTaste(p, CATALOG).filter((t) => t.kind === 'movie' && t.runtime <= EVENING) }),
};

const buildRows = (p, progress, rows) => rows.map((row) => {
  const made = BUILD[row.type](p, row, new Set(progress.keys()));
  return { id: [row.type, row.id ?? row.genre].filter(Boolean).join('-'), ...made, items: made.items.slice(0, ROW_MAX) };
}).filter((row) => row.items.length);

const demoFirstRows = (p, progress) => buildRows(p, progress, FIRST_ROWS);
const demoDeeperRows = (p, progress) => buildRows(p, progress, DEEPER_ROWS[p.id] ?? []);
const demoFeatured = (profileId) => titlesById(FEATURED[profileId] ?? Object.values(FEATURED)[0]);
const demoPopularRow = () => ({ id: 'popular', name: tr('row.popular'), items: by('popularity').slice(0, ROW_MAX) });

function demoSavedRow(saved, progress) {
  const known = new Set([...saved, ...progress.keys()]);
  for (const t of titlesById(saved)) {
    const items = without(titlesById(t.similar), known);
    if (items.length >= ROW_MIN) return { id: `saved-${t.id}`, name: tr('row.saved', { title: t.name }), items };
  }
  return null;
}

function demoPicks(p, progress) {
  const rows = [...demoFirstRows(p, progress), ...demoDeeperRows(p, progress)].filter((row) => !row.watching).map((row) => row.items);
  const mixed = Array.from({ length: ROW_MAX }, (_, i) => rows.map((items) => items[i])).flat().filter(Boolean);
  return [...new Set(mixed)].filter((t) => !progress.has(t.id));
}

function demoGenreTiles() {
  const used = new Set();
  return TILES.map((genre) => {
    const list = CATALOG.filter((t) => t.genres.includes(genre));
    const face = list.find((t) => !used.has(t.id)) ?? list[0];
    if (!face) return null;
    used.add(face.id);
    return { genre, name: genreName(genre), count: list.length, face };
  }).filter((g) => g && g.count >= ROW_MIN).slice(0, GENRE_TILES);
}

const demoInGenre = (genre) => CATALOG.filter((t) => t.genres.includes(genre)).sort((a, b) => b.popularity - a.popularity);
const plain = (s) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

function demoSearch(text) {
  const q = plain(text).trim();
  if (!q) return [];
  const rank = (t) => {
    const name = plain(t.name);
    if (name.startsWith(q)) return 0;
    if (name.includes(` ${q}`)) return 1;
    if (name.includes(q)) return 2;
    if (t.cast.some((c) => plain(c).includes(q))) return 3;
    return t.genres.some((g) => plain(g).startsWith(q) || plain(genreName(g)).startsWith(q)) ? 4 : 9;
  };
  return CATALOG.map((t) => [rank(t), t]).filter(([r]) => r < 9).sort((a, b) => a[0] - b[0]).map(([, t]) => t);
}

const DEMO_MAKER = {
  id: 'maker-sunbeam',
  name: 'Sunbeam',
  titles: ['singularity', 'charge', 'tears-of-steel', 'elephants-dream', 'tour-of-the-moon'],
};

function fuzzyHit(target, q) {
  if (!target || !q) return false;
  if (target.startsWith(q) || target.includes(q)) return true;
  if (q.length < 3 || Math.abs(target.length - q.length) > 2) return false;
  const slice = target.slice(0, Math.min(target.length, q.length + 1));
  let diff = 0;
  for (let i = 0, j = 0; i < q.length && j < slice.length; i++, j++) {
    if (q[i] !== slice[j]) {
      diff += 1;
      if (diff > 1) return false;
      if (q[i + 1] === slice[j]) j -= 1;
      else if (q[i] === slice[j + 1]) i -= 1;
    }
  }
  return true;
}

function demoFind({ q, word, genre } = {}) {
  if (word) {
    if (word === DEMO_MAKER.id) {
      const items = titlesById(DEMO_MAKER.titles);
      return {
        isComplete: true,
        words: [],
        rows: items.length ? [{ id: `word-${DEMO_MAKER.id}`, key: 'search_word', name: DEMO_MAKER.name, items }] : [],
        popular: null,
        genres: [],
        titles: byId,
      };
    }
    if (String(word).startsWith('genre-')) {
      const want = String(word).slice(6).toLowerCase();
      const matched = [...new Set(CATALOG.flatMap((t) => t.genres))].find((g) => g.toLowerCase() === want);
      const items = matched ? demoInGenre(matched) : [];
      const label = genreName(matched ?? want);
      return {
        isComplete: true,
        words: [],
        rows: items.length ? [{ id: `word-${word}`, key: 'search_word', name: label, items }] : [],
        popular: null,
        genres: [],
        titles: byId,
      };
    }
    return { isComplete: true, words: [], rows: [], popular: null, genres: [], titles: byId };
  }
  if (genre) {
    const matched = [...new Set(CATALOG.flatMap((t) => t.genres))].find((g) => g.toLowerCase() === String(genre).toLowerCase()) ?? genre;
    const items = demoInGenre(matched);
    return {
      isComplete: true,
      words: [],
      rows: items.length ? [{ id: `genre-${String(genre).toLowerCase()}`, key: 'genre', name: genreName(matched), items }] : [],
      popular: null,
      genres: [],
      titles: byId,
    };
  }
  if (q) {
    const needle = plain(q).trim();
    const words = [];
    if (fuzzyHit(plain(DEMO_MAKER.name), needle)) {
      words.push({ id: DEMO_MAKER.id, name: DEMO_MAKER.name, genre: null, label: DEMO_MAKER.name, items: titlesById(DEMO_MAKER.titles) });
    }
    const allGenres = [...new Set([...TILES, ...CATALOG.flatMap((t) => t.genres)])];
    for (const g of allGenres) {
      if (words.length >= 6) break;
      const gKey = g.toLowerCase();
      const label = genreName(g);
      if (fuzzyHit(plain(g), needle) || fuzzyHit(plain(label), needle)) {
        const items = demoInGenre(g);
        if (items.length) words.push({ id: `genre-${gKey}`, name: null, genre: gKey, label, items });
      }
    }
    const textMatches = demoSearch(q);
    const rows = [];
    if (words.length) {
      const top = words[0];
      rows.push({ id: `word-${top.id}`, key: 'search_word', name: top.label, items: top.items });
    }
    if (textMatches.length && rows.length < 2) {
      rows.push({ id: 'results', key: 'search_results', name: tr('search.results'), items: textMatches });
    }
    return {
      isComplete: true,
      words: words.map(({ items: _items, ...w }) => w),
      rows,
      popular: null,
      genres: [],
      titles: byId,
    };
  }
  const popular = demoPopularRow();
  return { isComplete: true, words: [], rows: [popular], popular, genres: demoGenreTiles(), titles: byId };
}

const demoHelpers = {
  featured: demoFeatured,
  firstRows: demoFirstRows,
  deeperRows: demoDeeperRows,
  popularRow: demoPopularRow,
  savedRow: demoSavedRow,
  picks: demoPicks,
  genreTiles: demoGenreTiles,
  inGenre: demoInGenre,
  search: demoSearch,
  find: demoFind,
  channels: () => CHANNELS,
  country: COUNTRY,
  credits: (id) => CREDITS[id] || 0,
  cues: CUES,
  originalOf,
  videoFiles,
  subtitleFiles,
  partsIn,
  mixedIndex: (t) => indexByTitle.get(t) ?? -1,
  households: HOUSEHOLDS,
  household: householdById,
};

function makeHomeData(profileId) {
  const person = store.person(profileId);
  if (!person) return { featured: [], rows: [], firstRows: [], deeperRows: [], titles: byId, isOld: false };
  const disliked = person.dislikedTitles;
  const keepRows = (list) => list
    .map((r) => (r.watching ? r : { ...r, items: r.items.filter((t) => !disliked.has(t.id)) }))
    .filter((r) => r.items.length > 0);
  const first = keepRows(demoFirstRows(person.profile, person.progress));
  const deeper = keepRows(demoDeeperRows(person.profile, person.progress));
  return {
    profile: profileId,
    featured: demoFeatured(profileId).filter((t) => !disliked.has(t.id)),
    firstRows: first,
    deeperRows: deeper,
    rows: [...first, ...deeper],
    titles: byId,
    isOld: false,
  };
}

function makeTitleDetail(profileId, id, season) {
  const t = titleById(id);
  if (!t) return null;
  const person = store.person(profileId);
  const progress = person?.progress.get(id) ?? null;
  const chosenSeason = season ?? progress?.s ?? t.seasons?.[0]?.n ?? null;
  const seasonObj = t.seasons?.find((s) => s.n === chosenSeason) ?? t.seasons?.[0] ?? null;
  const disliked = person?.dislikedTitles;
  return {
    id: t.id,
    title: t,
    cast: t.cast ?? [],
    isSaved: Boolean(person?.saved.includes(id)),
    isWatched: Boolean(person?.watchedTitles.has(id)),
    isDisliked: Boolean(disliked?.has(id)),
    play: t.kind === 'series' ? { season: progress?.s ?? t.seasons?.[0]?.n ?? 1, episode: progress?.e ?? t.seasons?.[0]?.episodes?.[0]?.n ?? 1, at: progress?.at ?? 0 } : { at: progress?.at ?? 0 },
    seasons: t.seasons ?? null,
    season: seasonObj?.n ?? null,
    episodes: (seasonObj?.episodes ?? []).map((ep) => ({
      ...ep,
      season: seasonObj?.n,
      isWatched: Boolean(person?.watchedTitles.has(id) || person?.watched.get(id)?.has(`${seasonObj?.n}/${ep.n}`)),
    })),
    isSimilarReady: true,
    similar: titlesById(t.similar ?? []).filter((s) => !disliked?.has(s.id)),
    titles: byId,
  };
}

function makeSavedData(profileId) {
  const person = store.person(profileId);
  if (!person) return { rows: [], titles: byId };
  const disliked = person.dislikedTitles;
  const saved = titlesById(person.saved);
  if (!saved.length) return { rows: [], titles: byId };
  const rows = [{ id: 'saved', name: tr('menu.saved'), items: saved }];
  const more = demoSavedRow(person.saved, person.progress);
  if (more) {
    const items = more.items.filter((t) => !disliked.has(t.id));
    if (items.length) rows.push({ ...more, items });
  }
  return { rows, titles: byId };
}

function makeHistoryData(profileId) {
  const person = store.person(profileId);
  if (!person) return { items: [], next: null, titles: byId };
  const items = [];
  const seen = new Set();
  const now = Date.now();
  let offsetDays = 1;
  for (const [id, prog] of person.progress) {
    const t = titleById(id);
    if (!t) continue;
    seen.add(id);
    const eps = person.watched.get(id);
    items.push({
      id,
      title: t,
      watchedAt: now - offsetDays++ * 86400000,
      isWatched: person.watchedTitles.has(id),
      isDisliked: person.dislikedTitles.has(id),
      at: prog.at ?? 0,
      episodes: t.kind === 'series' ? (eps?.size || 1) : null,
      last: prog.s ? { season: prog.s, episode: prog.e } : null,
    });
  }
  for (const id of person.watchedTitles) {
    if (seen.has(id)) continue;
    const t = titleById(id);
    if (!t) continue;
    seen.add(id);
    const eps = person.watched.get(id);
    items.push({
      id,
      title: t,
      watchedAt: now - offsetDays++ * 86400000,
      isWatched: true,
      isDisliked: person.dislikedTitles.has(id),
      at: 0,
      episodes: t.kind === 'series' ? (eps?.size || t.seasons?.reduce((n, s) => n + s.episodes.length, 0) || 1) : null,
      last: null,
    });
  }
  for (const id of person.dislikedTitles) {
    if (seen.has(id)) continue;
    const t = titleById(id);
    if (!t) continue;
    seen.add(id);
    items.push({
      id,
      title: t,
      watchedAt: now - offsetDays++ * 86400000,
      isWatched: false,
      isDisliked: true,
      at: 0,
      episodes: null,
      last: null,
    });
  }
  return { items, next: null, titles: byId };
}

function makeWhyData(profileId) {
  const person = store.person(profileId);
  const home = makeHomeData(profileId);
  return {
    profile: profileId,
    counts: (person?.profile.taste ?? []).map((genre, i) => ({ what: genre, weight: 1 - i * 0.15 })),
    not_counted: [],
    rows: home.rows.map((r) => ({
      id: r.id,
      name: r.name,
      titles: r.items.map((t, i) => ({ id: t.id, name: t.name, score: Number((1 - i * 0.05).toFixed(2)), parts: { taste: 0.7, rating: 0.3 }, seeds: person?.profile.forYou?.slice(0, 2) ?? [] })),
      left_out: [],
    })),
    titles: Object.fromEntries(CATALOG.map((t) => [t.id, { name: t.name }])),
  };
}

function makePickData(profileId) {
  const person = store.person(profileId);
  if (!person) return { picks: [], titles: byId };
  return { picks: demoPicks(person.profile, person.progress).filter((t) => !person.dislikedTitles.has(t.id)), titles: byId };
}

function makeSearchData(profileId, opts = {}) {
  return demoFind(opts);
}

export function createDemoSource() {
  const searchMem = new Map();
  return {
    isDemo: true,
    capabilities: { play: true, files: true, parts: true, save: true, liveTv: true, unwatch: true, download: true, watched: true, history: true, shown: true, dislike: true, elsewhere: true, find: true },
    can(feature) { return Boolean(this.capabilities[feature]); },
    isConnected: () => Boolean(householdById(store.household)),
    isAway: () => false,
    householdId: () => store.household,
    imagesPrefix: () => '',
    title: titleById,
    profile: profileById,
    picture: (size, file) => file,
    demo: demoHelpers,

    onUnauthorized() { return () => {}; },
    onStatus() { return () => {}; },

    async connect(code) {
      const found = HOUSEHOLDS.find((h) => h.code === code);
      if (!found) return { ok: false, error: 'wrong_code' };
      return { ok: true, household: found.id, people: found.people };
    },

    disconnect() {},
    async disconnectDevice() { return { ok: true }; },

    cachedLanguages: () => Object.entries(TONGUES).map(([code, name]) => ({ code, name, english_name: name })),
    async languages() { return { ok: true, data: this.cachedLanguages() }; },

    cachedProfiles: () => store.people,
    async profiles() { return { ok: true, data: store.people }; },
    cachedHealth: () => ({ can: ['dislike', 'find'] }),
    async health() { return { ok: true, data: { can: ['dislike', 'find'] }, can: ['dislike', 'find'] }; },

    cachedHome: (profileId) => makeHomeData(profileId),
    async home(profileId) { return { ok: true, data: makeHomeData(profileId) }; },

    cachedTitle: (profileId, id, season) => makeTitleDetail(profileId, id, season),
    async titleDetail(profileId, id, season) {
      const data = makeTitleDetail(profileId, id, season);
      return data ? { ok: true, data } : { ok: false, notFound: true };
    },

    cachedSearch: (profileId) => makeSearchData(profileId),
    cachedSearchResult: (profileId, key) => (profileId && key ? (searchMem.get(`${profileId}:${key}`) ?? null) : null),
    rememberSearchResult(profileId, key, entry) {
      if (!profileId || !key || !entry) return;
      searchMem.set(`${profileId}:${key}`, entry);
    },
    async search(profileId, opts = {}) { return { ok: true, data: makeSearchData(profileId, opts) }; },

    cachedSaved: (profileId) => makeSavedData(profileId),
    async saved(profileId) { return { ok: true, data: makeSavedData(profileId) }; },

    cachedPick: (profileId) => makePickData(profileId),
    async pick(profileId) { return { ok: true, data: makePickData(profileId) }; },

    async settings(profileId) { return { ok: true, data: { options: store.person(profileId)?.options ?? null, face: null } }; },
    async saveSettings() {
      try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(store.settings)); } catch { /* ignore */ }
      return { ok: true, data: { options: store.me.options, face: null } };
    },

    invalidateProfile() {},
    onStalePicture: () => () => {},
    reportStalePicture() {},
    dropStaleTitle() {},
    cachedLive: () => null,

    // Demo implementations of the five features:
    async play(profileId, route) { return { available: true, route }; },
    async files(profileId, route) { return { available: true, video: videoFiles(route), subtitles: subtitleFiles(route) }; },
    async parts(profileId, route, total) { return { available: true, parts: partsIn(route, total) }; },
    async save(profileId, titleId) { return { available: true, saved: store.toggleSaved(titleId) }; },
    async live() { return { available: true, channels: CHANNELS, country: COUNTRY }; },
    async liveWatched() { return { ok: true }; },
    async setWatched(profileId, titleId, body) {
      const prev = body?.before_demo ?? { watched: !body?.watched };
      return { ok: true, before: prev };
    },
    patchWatchedCache() {},
    optimisticDislike() {},
    rollbackDislike() {},
    async setDislike(profileId, titleId, on) {
      return { ok: true, id: titleId, isDisliked: Boolean(on) };
    },
    cachedHistory: (profileId) => makeHistoryData(profileId),
    async history(profileId) { return { ok: true, data: makeHistoryData(profileId) }; },
    async sendShown() { return { ok: true }; },
    async why(profileId) { return { ok: true, data: makeWhyData(profileId) }; },
  };
}

let demoActive = false;

export function enableDemo({ forceReload = false, trailers = false } = {}) {
  const src = createDemoSource();
  src.capabilities.trailers = trailers;
  for (const t of CATALOG) t.trailer = trailers ? trailerOf.get(t.id) : null;
  useSource(src);
  setTongues(TONGUES);
  if (forceReload || !demoActive || !store.person(PROFILES[0].id)) {
    store.loadDemo(PROFILES, householdById);
  }
  demoActive = true;
  return src;
}

export function resetDemoFlag() {
  demoActive = false;
}

// Preview bar and fake remote — built ONLY when ?demo=1 is active. -----------

const node = (tag, attrs = {}, ...children) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') n.className = v;
    else n.setAttribute(k, v === true ? '' : String(v));
  }
  n.append(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
  return n;
};

const btn = (label, attrs = {}) => node('button', { type: 'button', ...attrs }, label);
const group = (label, ...items) => node('div', { class: 'deck-views', role: 'group', 'aria-label': label }, ...items);
const formatCode = (code) => `${code.slice(0, 4)} ${code.slice(4)}`;

export function mountDeck() {
  const existing = document.querySelector('#deck');
  if (existing) existing.remove();
  const codeLabels = { family: 'Family', one: 'One person' };
  const codeButtons = HOUSEHOLDS.map((h) => btn(`${codeLabels[h.id] ?? h.id} ${formatCode(h.code)}`, { 'data-code': h.code }));
  const bar = node('header', { class: 'deck-bar' },
    group('Format', btn('TV', { 'data-view': 'tv' }), btn('Desktop', { 'data-view': 'desktop' }), btn('Phone', { 'data-view': 'phone' })),
    group('Pretend search time', node('span', {}, 'Search takes'), btn('0 s', { 'data-find': '0' }), btn('5 s', { 'data-find': '5' }), btn('20 s', { 'data-find': '20' }), btn('Nothing found', { id: 'nothing' })),
    group('Loading screen', node('span', {}, 'Waiting'), btn('1', { 'data-wait': '1' }), btn('2', { 'data-wait': '2' }), btn('3', { 'data-wait': '3' })),
    group('Pictures on the cards', node('span', {}, 'Card art'), btn('Real', { 'data-art': 'real' }), btn('Some missing', { 'data-art': 'mixed' })),
    group('Motion', node('span', {}, 'Motion'), btn('Full', { 'data-motion': 'full' }), btn('Light', { 'data-motion': 'light' }), btn('None', { 'data-motion': 'none' })),
    group('End of the episode that is playing', node('span', {}, 'Episode ends'), btn('Next one', { 'data-ending': 'next' }), btn('Fell asleep', { 'data-ending': 'ask' })),
    group('Connecting this device', btn('Not connected', { id: 'disconnect' }), ...codeButtons),
    btn('Leave and reopen app', { id: 'leave' }),
    node('p', { class: 'deck-state' }, 'Trailer: ', node('span', { id: 'trailer' }, 'idle')),
    btn('Hide bar', { id: 'hide' }),
  );
  const remote = node('aside', { class: 'remote', 'aria-label': 'Remote control' },
    node('div', { class: 'remote-ring' },
      btn('', { 'data-key': 'up', 'aria-label': 'Up' }),
      btn('', { 'data-key': 'left', 'aria-label': 'Left' }),
      btn('OK', { 'data-key': 'enter' }),
      btn('', { 'data-key': 'right', 'aria-label': 'Right' }),
      btn('', { 'data-key': 'down', 'aria-label': 'Down' }),
    ),
    node('div', { class: 'remote-low' }, btn('Back', { 'data-key': 'back' })),
  );
  const deck = node('div', { id: 'deck' }, bar, remote);
  document.body.prepend(deck);
  return deck;
}
