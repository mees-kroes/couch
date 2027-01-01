// The client of the Couch service (at the same address as the page, or window.COUCH_BASE in packaged apps),
// and the active source holder. When ?demo=1 is active, main.js swaps in the sample source from demo.js.
import { noteClock } from './clock.js';
import { assignHouseholdFaces } from './face.js';
import { hasText, spoken, tr } from './language.js';
import { normLang, optionsFromApi, optionsToApi, setTongues } from './options.js';
import {
  clearLocalPlaces, clearPendingStops, dropPendingStop, isReportStale,
  noteReportSent, queuePendingStop, readPendingStops, resetSentMarks, stopFilmKey,
} from './places.js';

const DEVICE_KEY = 'couch-device';
const ANSWER_WAIT_MS = 60000; // the service itself never takes longer than 45 seconds for an answer
const CACHE_PREFIX = 'couch-cache:';
const TITLE_CACHE_MAX = 6;
const STALE_PICTURE_COOLDOWN_MS = 15000;
const PLAY_TURNS_MAX = 3;
const PLAY_WAIT_MAX_S = 10;
let apiCallObserver = null;

export function setApiCallObserver(fn) {
  apiCallObserver = typeof fn === 'function' ? fn : null;
}

function noteApiCall(path, status, ms, ok, error = null) {
  if (!apiCallObserver || !path || path.startsWith('/api/diary')) return;
  if (ok && ms <= 1000) return;
  try {
    apiCallObserver({ route: path, status, ms, error });
  } catch { /* silent */ }
}
const LIVE_KIND_MAP = {
  general: 'general',
  sport: 'sport',
  movies: 'movies',
  kids: 'kids',
  news: 'news',
  documentary: 'documentaries',
  documentaries: 'documentaries',
  music: 'music',
  regional: 'regional',
  other: 'other',
  radio: 'radio',
  events: 'events',
  nonstop: 'nonstop',
};
const SERVICE_KIND = { documentaries: 'documentary' };

const QUALITY_LABELS = { '4k': '4K', full_hd: 'Full HD', hd: 'HD', sd: 'SD' };
const RELEASE_BRANDS = {
  bluray: 'Blu-ray',
  dvd: 'DVD',
};
const NOT_PLAYABLE_REASONS = new Set(['not_playable', 'cant_play', 'none_playable', 'unsupported', 'incompatible']);

// All 24 genres defined by the service API, in their canonical lower-case form.
export const API_GENRES = [
  'action', 'adventure', 'animation', 'comedy', 'crime', 'documentary', 'drama', 'family',
  'fantasy', 'history', 'horror', 'kids', 'music', 'mystery', 'news', 'reality',
  'romance', 'sci-fi', 'soap', 'talk', 'thriller', 'tv-movie', 'war', 'western',
];

// Normalizes both API ('sci-fi', 'tv-movie') and sample ('Sci-fi', 'Action') genre names to our lang key suffix.
export const genreKey = (genre) => {
  const s = String(genre ?? '').trim();
  return s ? s[0].toUpperCase() + s.slice(1).toLowerCase() : '';
};

export const genreName = (genre) => {
  const key = `genre.${genreKey(genre)}`;
  return hasText(key) ? tr(key) : String(genre ?? '');
};

export const genreShort = (genre) => {
  const k = genreKey(genre);
  if (hasText(`genre.short.${k}`)) return tr(`genre.short.${k}`);
  if (hasText(`genre.${k}`)) return tr(`genre.${k}`);
  return String(genre ?? '');
};

export function wordLabel(word) {
  if (!word || typeof word !== 'object') return '';
  return word.genre ? genreName(word.genre) : String(word.name ?? '').trim();
}

export function wordKind(id) {
  const s = String(id ?? '').trim();
  const i = s.indexOf('-');
  return i > 0 ? s.slice(0, i) : s;
}

export function releaseLabel(file) {
  const rel = String(file?.release ?? '').trim().toLowerCase();
  if (rel && Object.prototype.hasOwnProperty.call(RELEASE_BRANDS, rel)) return RELEASE_BRANDS[rel];
  if (rel && hasText(`release.${rel}`)) return tr(`release.${rel}`);
  return file?.addon ? String(file.addon) : '';
}

export function countryLabel(code) {
  if (!code) return '';
  const lower = String(code).toLowerCase();
  if (hasText(`country.${lower}`)) return tr(`country.${lower}`);
  const upper = String(code).toUpperCase();
  try {
    if (typeof Intl !== 'undefined' && Intl.DisplayNames) {
      return new Intl.DisplayNames([spoken()], { type: 'region' }).of(upper) || upper;
    }
  } catch { /* old TV engines lack Intl.DisplayNames */ }
  return upper;
}

// Translates a row's { key, values } from the service through the language files.
export function rowName(name) {
  if (!name) return '';
  if (typeof name === 'string') return name;
  const { key, values = {} } = name;
  switch (key) {
    case 'continue_watching': return tr('row.continue');
    case 'for_you': return tr('row.forYou');
    case 'series_to_start': return tr('row.seriesToStart');
    case 'movies_for_you': return tr('row.movies');
    case 'series_for_you': return tr('row.series');
    case 'greats_for_you': return tr('row.greats');
    case 'think_you_like': return tr('row.like');
    case 'because_you_watched': return tr('row.watched', { title: values.title ?? '' });
    case 'because_you_saved': return tr('row.saved', { title: values.title ?? '' });
    case 'because_you_like_genre': {
      const k = `like.${genreKey(values.genre)}`;
      return hasText(k) ? tr(k) : genreName(values.genre);
    }
    case 'streaming_in_country': return tr('row.streaming', { country: countryLabel(values.country) });
    case 'best_now': return tr('row.best');
    case 'movie_tonight': return tr('row.tonight');
    case 'popular_movies': return tr('row.popularMovies');
    case 'popular_series': return tr('row.popularSeries');
    case 'greats': return tr('row.greatsAll');
    case 'highly_rated_genre': return tr('row.highlyRated', { genre: genreName(values.genre) });
    case 'new_at_home': return tr('row.newAtHome');
    case 'genre': return values.genre ? genreName(values.genre) : '';
    case 'from_country': return values.country ? tr('row.fromCountry', { country: countryLabel(values.country) }) : '';
    case 'short_films': return tr('row.shortFilms');
    case 'short_series': return tr('row.shortSeries');
    case 'true_story': return tr('row.trueStory');
    case 'classics': return tr('row.classics');
    case 'top_in_country': return values.list === 'netflix' && values.country
      ? tr('row.topNetflix', { country: countryLabel(values.country) }) : '';
    case 'which_liked': return tr('row.whichLiked');
    case 'saved': return tr('menu.saved');
    case 'list_started': return tr('list.started');
    case 'list_movies': return tr('list.movies');
    case 'list_series': return tr('list.series');
    case 'list_soon': return tr('list.soon');
    case 'popular_now': return tr('row.popular');
    case 'search_results': return tr('search.results');
    case 'search_word': {
      const list = Array.isArray(name.words) ? name.words : (Array.isArray(values.words) ? values.words : []);
      return list.map(wordLabel).filter(Boolean).join(', ');
    }
    default: return '';
  }
}

function normalizeLiveKind(kind) {
  const k = String(kind ?? '').trim().toLowerCase();
  return LIVE_KIND_MAP[k] ?? 'other';
}

// Base URL helpers (window.COUCH_BASE for packaged TV/phone apps) ------------

export function baseUrl() {
  const raw = globalThis.COUCH_BASE;
  return typeof raw === 'string' && raw.trim() ? raw.trim().replace(/\/+$/, '') : '';
}

// Every request that can carry the device token must stay on our own service:
// the path must begin with /api/ or /img/ and may not begin with // or contain a scheme.
export function isOwnServicePath(path) {
  if (typeof path !== 'string') return false;
  if (!path || path.startsWith('//')) return false;
  if (/[\r\n\0\\]/.test(path)) return false;
  if (/[a-z][a-z0-9+.-]*:/i.test(path)) return false;
  if (!path.startsWith('/api/') && !path.startsWith('/img/')) return false;
  const pathname = path.split(/[?#]/, 1)[0];
  if (/(?:^|\/)(?:\.|%2e){1,2}(?:\/|$)/i.test(pathname)) return false;
  return true;
}

// Local files served by the Android app itself (never carry the device token).
export function isKeptPath(path) {
  if (typeof path !== 'string') return false;
  if (!path || path.startsWith('//')) return false;
  if (/[\r\n\0\\]/.test(path)) return false;
  if (/[a-z][a-z0-9+.-]*:/i.test(path)) return false;
  if (!path.startsWith('/kept/')) return false;
  const pathname = path.split(/[?#]/, 1)[0];
  if (/(?:^|\/)(?:\.|%2e){1,2}(?:\/|$)/i.test(pathname)) return false;
  return true;
}

export function apiUrl(path) {
  if (!isOwnServicePath(path)) return null;
  const base = baseUrl();
  if (base) return `${base}${path}`;
  return typeof location !== 'undefined' && location.origin && location.origin !== 'null' ? `${location.origin}${path}` : path;
}

export function assetUrl(path) {
  if (!path) return '';
  if (/^https?:\/\//i.test(path)) return path;
  const base = baseUrl();
  if (!base) return path;
  return `${base}/${path.replace(/^\/+/, '')}`;
}

const cleanImages = (prefix) => (prefix ? (prefix.endsWith('/') ? prefix : `${prefix}/`) : '');

export function pictureUrl(images, size, file) {
  if (!images || !size || !file) return null;
  const path = `${cleanImages(images)}${size}/${file}`;
  if (/^https?:\/\//i.test(path)) return path;
  const base = baseUrl();
  return base ? `${base}${path.startsWith('/') ? path : `/${path}`}` : path;
}

// Storage helpers ------------------------------------------------------------

function readStorage(key) {
  try { return JSON.parse(localStorage.getItem(key)); } catch { return null; }
}

function writeStorage(key, value) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* private mode or full quota */ }
}

function removeStorage(key) {
  try { localStorage.removeItem?.(key); } catch { /* ignore */ }
}

function clearCachesFor(household) {
  if (!household) return;
  const prefix = `${CACHE_PREFIX}${household}:`;
  try {
    if (typeof localStorage.length === 'number' && localStorage.key) {
      const toDrop = [];
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && k.startsWith(prefix)) toDrop.push(k);
      }
      for (const k of toDrop) localStorage.removeItem(k);
    }
  } catch { /* ignore */ }
}

function clearAllCaches() {
  try {
    if (typeof localStorage.length === 'number' && localStorage.key) {
      const toDrop = [];
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && k.startsWith(CACHE_PREFIX)) toDrop.push(k);
      }
      for (const k of toDrop) localStorage.removeItem(k);
    }
  } catch { /* ignore */ }
}

function parseRetryAfter(header) {
  if (!header) return 5;
  const text = String(header).trim();
  if (/^\d+$/.test(text)) return Math.max(1, Number(text));
  const at = Date.parse(text);
  if (Number.isFinite(at)) return Math.max(1, Math.ceil((at - Date.now()) / 1000));
  return 5;
}

// Some guides write the day where the name of the episode belongs: "30.12.2026, 20:00".
const ONLY_A_DAY = /^\d{1,4}[./-]\d{1,2}[./-]\d{1,4}(\D{1,3}\d{1,2}[.:]\d{2})?$/;
function episodeName(show) {
  const name = show?.episode ? String(show.episode).trim() : '';
  return name && !ONLY_A_DAY.test(name) ? name : null;
}

// A guide that only repeats the name of the channel says nothing about what is on.
function saysSomething(show, channelName) {
  if (!show || typeof show !== 'object' || !show.name) return false;
  return Boolean(episodeName(show)) || String(show.name).trim().toLowerCase() !== String(channelName ?? '').trim().toLowerCase();
}

function normalizeChannel(raw, images) {
  if (!raw || typeof raw !== 'object' || !raw.id) return null;
  const now = saysSomething(raw.now, raw.name) ? {
    name: String(raw.now.name),
    episode: episodeName(raw.now),
    synopsis: raw.now.synopsis ? String(raw.now.synopsis) : null,
    picture: raw.now.picture ? pictureUrl(images, 'programme', raw.now.picture) : null,
    startAt: Number(raw.now.start_at),
    endAt: Number(raw.now.end_at),
  } : null;
  const next = saysSomething(raw.next, raw.name) ? {
    name: String(raw.next.name),
    episode: episodeName(raw.next),
    picture: raw.next.picture ? pictureUrl(images, 'programme', raw.next.picture) : null,
    startAt: Number(raw.next.start_at),
    endAt: Number(raw.next.end_at),
  } : null;
  return {
    id: String(raw.id),
    number: Number.isInteger(raw.number) && raw.number > 0 ? raw.number : null,
    name: String(raw.name ?? ''),
    country: String(raw.country ?? '').toLowerCase(),
    kind: normalizeLiveKind(raw.kind),
    hasPicture: raw.picture === true,
    startsAt: Number.isFinite(raw.starts_at) ? raw.starts_at : null,
    about: raw.about ? String(raw.about) : null,
    logoFile: raw.logo ? String(raw.logo) : null,
    logo: raw.logo ? pictureUrl(images, 'channel', raw.logo) : null,
    sources: Number.isInteger(raw.sources) && raw.sources > 0 ? raw.sources : 1,
    isSaved: Boolean(raw.is_saved),
    now,
    next,
    fromService: true,
  };
}

// One part of a line of channels, as `GET /api/live?list=…` sends it.
function normalizeLine(raw, images, knownChannels) {
  const channels = (Array.isArray(raw?.channels) ? raw.channels : []).map((item) => normalizeChannel(item, images)).filter(Boolean);
  for (const c of channels) knownChannels.set(c.id, c);
  const kindOf = (kind) => (kind === 'all' ? kind : normalizeLiveKind(kind));
  const counted = (list, name, fix) => (Array.isArray(list) ? list : []).filter((x) => x?.[name]).map((x) => ({ [name]: fix(String(x[name])), channels: Number(x.channels) || 0 }));
  const found = raw?.found?.id && Number.isInteger(raw.found.index) ? { id: String(raw.found.id), index: raw.found.index } : null;
  return {
    readAt: raw?.read_at ?? null,
    isOld: Boolean(raw?.is_old),
    list: String(raw?.list ?? '').toLowerCase(),
    kind: kindOf(raw?.kind ?? 'all'),
    lists: counted(raw?.lists, 'list', (name) => name.toLowerCase()),
    kinds: counted(raw?.kinds, 'kind', kindOf),
    saved: Array.isArray(raw?.saved) ? raw.saved.map(String) : [],
    total: Number(raw?.total) || 0,
    from: Number(raw?.from) || 0,
    found,
    channels,
  };
}

function normalizeLive(raw, images, knownChannels, defaultCountryHint) {
  const channels = [];
  for (const item of Array.isArray(raw?.channels) ? raw.channels : []) {
    const c = normalizeChannel(item, images);
    if (!c) continue;
    knownChannels.set(c.id, c);
    channels.push(c);
  }
  const countries = [...new Set((Array.isArray(raw?.countries) ? raw.countries : []).map((c) => String(c).toLowerCase()).filter(Boolean))];
  const saved = Array.isArray(raw?.saved) ? raw.saved.map(String) : [];
  const mostWatched = Array.isArray(raw?.most_watched) ? raw.most_watched.map(String) : [];
  const defaultCountry = (defaultCountryHint && countries.includes(defaultCountryHint))
    ? defaultCountryHint
    : (countries[0] ?? defaultCountryHint ?? 'nl');
  return {
    readAt: raw?.read_at ?? null,
    isOld: Boolean(raw?.is_old),
    countries,
    defaultCountry,
    saved,
    mostWatched,
    channels,
  };
}

// Normalizers ----------------------------------------------------------------

function normalizeChart(raw) {
  if (!raw || typeof raw !== 'object') return null;
  if (raw.list === 'netflix') {
    const rank = Number(raw.rank);
    const country = typeof raw.country === 'string' ? raw.country.trim() : '';
    if (Number.isInteger(rank) && rank > 0 && country) return { list: 'netflix', country: country.toUpperCase(), rank };
    return null;
  }
  if (raw.list === 'week') return { list: 'week' };
  return null;
}

function normalizeTitle(id, raw, images) {
  const art = raw?.art ?? {};
  const kind = art.kind || 'text';
  // Wide cards use poster-large (480px wide, same width as card) when only an upright poster exists.
  const cardSize = kind === 'poster' ? 'poster-large' : 'card';
  const cardUrl = art.card ? pictureUrl(images, cardSize, art.card) : null;
  const logoUrl = art.logo?.file ? pictureUrl(images, 'logo', art.logo.file) : null;
  const heroFile = art.hero || null;
  const place = raw?.place ? {
    s: raw.place.season ?? null,
    e: raw.place.episode ?? null,
    episodeName: raw.place.episode_name ?? null,
    at: Number.isFinite(raw.place.at) ? raw.place.at : 0,
    minutesLeft: Number.isFinite(raw.place.minutes_left) ? raw.place.minutes_left : null,
    still: raw.place.still ? pictureUrl(images, 'still', raw.place.still) : null,
    isNew: Boolean(raw.place.is_new),
  } : null;
  const durationPart = Array.isArray(raw?.length) ? raw.length.find((l) => l?.key === 'duration' || l?.key === 'per_episode') : null;
  return {
    id,
    kind: raw?.kind === 'series' ? 'series' : 'movie',
    name: raw?.name ?? '',
    year: raw?.year ? String(raw.year) : '',
    lastYear: raw?.last_year ? String(raw.last_year) : null,
    genres: Array.isArray(raw?.genres) ? raw.genres : [],
    length: Array.isArray(raw?.length) ? raw.length : [],
    runtime: durationPart?.minutes ?? null,
    score: typeof raw?.rating === 'number' ? raw.rating.toFixed(1) : null,
    chart: normalizeChart(raw?.chart),
    synopsis: raw?.synopsis ?? '',
    trailer: raw?.trailer ?? null,
    cast: [],
    artKind: kind,
    artTall: Boolean(art.is_tall),
    card: cardUrl,
    clean: kind !== 'poster' ? cardUrl : null,
    poster: kind === 'poster' ? cardUrl : null,
    logo: logoUrl,
    logoRatio: art.logo?.ratio ?? null,
    wide: heroFile ? pictureUrl(images, 'wide', heroFile) : null,
    heroTv: heroFile ? pictureUrl(images, 'hero-tv', heroFile) : null,
    heroPick: heroFile ? pictureUrl(images, 'hero-pick', heroFile) : null,
    heroDesktop: heroFile ? pictureUrl(images, 'hero-desktop', heroFile) : null,
    heroPhone: heroFile ? pictureUrl(images, 'hero-phone', heroFile) : null,
    place,
    outOn: raw?.out_on ?? null,
    isWatched: typeof raw?.is_watched === 'boolean' ? raw.is_watched : null,
    isDisliked: typeof raw?.is_disliked === 'boolean' ? raw.is_disliked : null,
    fromService: true,
  };
}

function normalizeTitlesMap(rawTitles, images, known) {
  const map = new Map();
  if (!rawTitles || typeof rawTitles !== 'object') return map;
  for (const [id, raw] of Object.entries(rawTitles)) {
    const prev = known.get(id);
    const next = normalizeTitle(id, raw, images);
    if (prev?.cast?.length && !next.cast.length) next.cast = prev.cast;
    if (prev?.seasons && !next.seasons) next.seasons = prev.seasons;
    if (prev?.play && !next.play) next.play = prev.play;
    known.set(id, next);
    map.set(id, next);
  }
  return map;
}

function normalizeRows(rawRows, titlesMap, { canElsewhere = false } = {}) {
  if (!Array.isArray(rawRows)) return [];
  return rawRows.map((row) => {
    const key = row?.name && typeof row.name === 'object' ? (row.name.key ?? null) : null;
    if (key === 'which_liked' && !canElsewhere) return null;
    const name = rowName(row.name);
    // An unknown row key from a newer service is skipped cleanly.
    if (key && !name) return null;
    const items = (Array.isArray(row.titles) ? row.titles : []).map((id) => titlesMap.get(id)).filter(Boolean);
    const watching = row.id === 'continue' || key === 'continue_watching';
    const removable = watching || key === 'list_started' || row.id === 'list_started';
    const soon = key === 'list_soon' || row.id === 'list_soon';
    const elsewhere = key === 'which_liked';
    return { id: row.id, key, nameSpec: row.name, name, watching, removable, soon, elsewhere, items };
  }).filter((row) => row && row.items.length);
}

function normalizeProfiles(raw) {
  const list = Array.isArray(raw?.profiles) ? raw.profiles : [];
  // Locked profiles (PIN at AIOStreams) are not supported yet — hide them calmly.
  const open = list.filter((p) => !p.is_locked);
  const faces = assignHouseholdFaces(open.map((p) => ({ id: p.id, face: p.settings?.face ?? null })));
  // Who is hidden is not in the list, except when there is nobody else. An older service does not say who that is:
  // there it is the account of the household itself, which is no person once there are people in it.
  const seen = open.filter((p) => !(p.is_hidden ?? p.id === raw.household));
  return (seen.length ? seen : open).map((p) => {
    const picked = faces.get(p.id) ?? { animal: 'fox', colour: 'own', chosen: null };
    return {
      id: p.id,
      name: p.name ?? '',
      animal: picked.animal,
      colour: picked.colour,
      avatar: assetUrl(`assets/avatars/${picked.animal}.svg`),
      face: picked.chosen,
      options: optionsFromApi(p.settings),
    };
  });
}

function normalizeHome(raw, images, known, opts) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const rows = normalizeRows(raw?.rows, titles, opts);
  const featured = (Array.isArray(raw?.featured) ? raw.featured : []).map((id) => titles.get(id)).filter(Boolean);
  const heroTitle = raw?.hero && typeof raw.hero === 'object' && raw.hero.id ? titles.get(raw.hero.id) : null;
  const hero = heroTitle ? { id: heroTitle.id, title: heroTitle, from: raw.hero.from === 'pick' ? 'pick' : 'continue' } : null;
  return {
    profile: raw?.profile ?? null,
    language: raw?.language ?? null,
    readAt: raw?.read_at ?? null,
    keptAt: raw?.kept_at ?? 0, // when this device wrote it down, by its own clock
    isOld: Boolean(raw?.is_old),
    hero,
    featured,
    rows,
    titles,
  };
}

function normalizeHistory(raw, images, known) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const items = (Array.isArray(raw?.items) ? raw.items : []).map((item) => {
    if (!item || !item.id) return null;
    const t = titles.get(item.id) ?? known.get(item.id) ?? null;
    return {
      id: String(item.id),
      title: t,
      watchedAt: item.watched_at ?? null,
      isWatched: Boolean(item.is_watched),
      isDisliked: Boolean(item.is_disliked),
      at: Number.isFinite(item.at) ? item.at : 0,
      episodes: Number.isFinite(item.episodes) ? item.episodes : null,
      last: item.last && typeof item.last === 'object'
        ? { season: item.last.season ?? null, episode: item.last.episode ?? null }
        : null,
    };
  }).filter(Boolean);
  return { items, next: raw?.next ?? null, titles };
}

function normalizeTitleDetail(raw, images, known) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const id = raw.id;
  const base = normalizeTitle(id, raw.title, images);
  base.cast = Array.isArray(raw.cast) ? raw.cast : [];
  base.isSaved = Boolean(raw.is_saved);
  base.isWatched = Boolean(raw.is_watched);
  base.isDisliked = Boolean(raw.is_disliked);
  base.play = raw.play ? {
    season: raw.play.season ?? null,
    episode: raw.play.episode ?? null,
    at: Number.isFinite(raw.play.at) ? raw.play.at : 0,
  } : null;
  const seasons = Array.isArray(raw.seasons)
    ? raw.seasons.map((s) => ({ n: s.season, count: s.episodes, watched: s.watched ?? 0, episodes: null }))
    : null;
  const episodes = Array.isArray(raw.episodes)
    ? raw.episodes.map((e) => ({
      n: e.episode,
      season: e.season,
      name: e.name ?? '',
      synopsis: e.synopsis ?? '',
      runtime: e.minutes || null,
      still: e.still ? pictureUrl(images, 'still', e.still) : null,
      outOn: e.out_on ?? e.air_date ?? null,
      isOut: typeof e.is_out === 'boolean' ? e.is_out : null,
      isWatched: Boolean(e.is_watched),
      at: Number.isFinite(e.at) ? e.at : 0,
    }))
    : [];
  const currentSeason = episodes[0]?.season ?? base.play?.season ?? seasons?.[0]?.n ?? null;
  if (seasons && currentSeason !== null) {
    const slot = seasons.find((s) => s.n === currentSeason);
    if (slot) slot.episodes = episodes;
  }
  base.seasons = seasons;
  const similar = (Array.isArray(raw.similar) ? raw.similar : []).map((sid) => titles.get(sid)).filter(Boolean);
  base.similar = similar.map((s) => s.id);
  known.set(id, base);
  return {
    id,
    title: base,
    cast: base.cast,
    isSaved: base.isSaved,
    isWatched: base.isWatched,
    isDisliked: base.isDisliked,
    play: base.play,
    seasons,
    season: currentSeason,
    episodes,
    isSimilarReady: raw.is_similar_ready !== false,
    similar,
    titles,
  };
}

function normalizeSearch(raw, images, known, { isQuery = false } = {}) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const allRows = normalizeRows(raw?.rows, titles);
  const rows = isQuery ? allRows.slice(0, 2) : allRows;
  const words = (Array.isArray(raw?.words) ? raw.words : [])
    .map((w) => {
      if (!w || typeof w !== 'object' || !w.id) return null;
      const label = wordLabel(w);
      if (!label) return null;
      return { id: String(w.id), name: w.name ?? null, genre: w.genre ?? null, label };
    })
    .filter(Boolean)
    .slice(0, 6);
  const genres = (Array.isArray(raw?.genres) ? raw.genres : []).map((g) => ({
    genre: g.genre,
    name: genreName(g.genre),
    face: titles.get(g.face) ?? null,
  }));
  const popular = allRows.find((r) => r.id === 'popular' || r.nameSpec?.key === 'popular_now') ?? null;
  const isComplete = raw?.is_complete !== false;
  return { rows, popular, genres, words, isComplete, titles };
}

function normalizeSaved(raw, images, known) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const rows = normalizeRows(raw?.rows, titles);
  return { rows, titles };
}

function normalizePick(raw, images, known) {
  const titles = normalizeTitlesMap(raw?.titles, images, known);
  const picks = (Array.isArray(raw?.picks) ? raw.picks : []).map((id) => titles.get(id)).filter(Boolean);
  return { picks, titles };
}

function normalizeNext(raw, images) {
  const next = raw?.next ? {
    s: raw.next.season,
    e: raw.next.episode,
    name: raw.next.name ?? '',
    synopsis: raw.next.synopsis ?? '',
    runtime: raw.next.minutes || null,
    still: raw.next.still ? pictureUrl(images, 'still', raw.next.still) : null,
    isWatched: Boolean(raw.next.is_watched),
    at: Number.isFinite(raw.next.at) ? raw.next.at : 0,
  } : null;
  return {
    next,
    countdownSeconds: Number.isFinite(raw?.countdown_seconds) && raw.countdown_seconds > 0 ? raw.countdown_seconds : 10,
    askAfter: Number.isInteger(raw?.ask_after) ? raw.ask_after : null,
  };
}

function normalizeChoice(raw) {
  if (!raw || typeof raw !== 'object') return {};
  const out = {};
  if (typeof raw.audio === 'string' && raw.audio) out.audio = normLang(raw.audio) || raw.audio;
  if (typeof raw.subtitles_on === 'boolean') out.subtitlesOn = raw.subtitles_on;
  if (typeof raw.subtitle === 'string' && raw.subtitle) out.subtitle = normLang(raw.subtitle) || raw.subtitle;
  return out;
}

function normalizePlayReady(raw) {
  const parts = (Array.isArray(raw.parts) ? raw.parts : [])
    .filter((p) => p && Number.isFinite(p.start_ms) && Number.isFinite(p.end_ms) && p.end_ms > p.start_ms)
    .map((p) => ({
      kind: p.kind === 'ads' ? 'ad' : p.kind,
      start: p.start_ms / 1000,
      end: p.end_ms / 1000,
    }));

  const groups = (Array.isArray(raw.groups) ? raw.groups : [])
    .filter((g) => g && Array.isArray(g.files) && g.files.length)
    .map((g) => {
      const quality = QUALITY_LABELS[g.quality] ?? String(g.quality ?? '').toUpperCase();
      const files = g.files.map((f) => ({
        id: f.id,
        quality,
        qualityKey: g.quality,
        hdr: Boolean(f.is_hdr),
        instant: Boolean(f.is_instant),
        from: releaseLabel(f),
        release: f.release ?? null,
        addon: f.addon ?? null,
        rejected: Boolean(f.is_rejected),
        languages: [...new Set((Array.isArray(f.subtitles) ? f.subtitles : []).map(normLang).filter(Boolean))],
        audio: [...new Set((Array.isArray(f.audio) ? f.audio : []).map(normLang).filter(Boolean))].map((language) => ({ language, kind: 'main' })),
      }));
      return { quality, qualityKey: g.quality, files };
    });

  const audio = (Array.isArray(raw.audio) ? raw.audio : []).map((a, i) => ({
    index: Number.isInteger(a.index) ? a.index : i,
    track: Number.isInteger(a.track) ? a.track : null,
    language: normLang(a.language),
    isDefault: Boolean(a.is_default),
    channels: a.channels ?? null,
  }));

  const subtitles = [];
  for (const entry of Array.isArray(raw.subtitles) ? raw.subtitles : []) {
    const lang = normLang(entry?.language);
    if (!lang) continue;
    const tracks = (Array.isArray(entry.tracks) ? entry.tracks : []).map((t) => {
      const origin = t.origin || 'other';
      return {
        id: t.id,
        language: lang,
        origin,
        how: origin === 'embedded' ? 'inside' : origin === 'matched' ? 'exact' : 'lined',
        index: Number.isInteger(t.index) ? t.index : null,
        track: Number.isInteger(t.track) ? t.track : null,
        url: t.url ?? null,
        isForced: Boolean(t.is_forced),
        isSdh: Boolean(t.is_sdh),
        sure: origin === 'embedded' || origin === 'matched' ? true : t.is_synced !== false,
      };
    });
    if (tracks.length) subtitles.push({ language: lang, tracks });
  }

  const hasPlaceAt = Object.prototype.hasOwnProperty.call(raw, 'place_at');
  const placeAt = hasPlaceAt && Number.isFinite(raw.place_at) ? raw.place_at : null;

  return {
    playId: raw.id,
    titleId: raw.title ?? null,
    season: raw.season ?? null,
    episode: raw.episode ?? null,
    watchedBefore: Boolean(raw.watched_before),
    expectedSeconds: raw.expected_ms > 0 ? raw.expected_ms / 1000 : 0,
    hasPlaceAt,
    placeAt,
    parts,
    chosen: raw.chosen ?? null,
    chosenBytes: raw.chosen_bytes > 0 ? raw.chosen_bytes : 0,
    stream: raw.stream ?? null,
    audio,
    defaultAudio: raw.default_audio ?? null,
    subtitles,
    defaultSubtitle: raw.default_subtitle ?? null,
    hiddenInside: (Array.isArray(raw.hidden_inside) ? raw.hidden_inside : []).filter(Number.isInteger),
    scenes: isOwnServicePath(raw.scenes) ? assetUrl(raw.scenes) : null,
    groups,
  };
}

// Too many questions at once says nothing about the film: wait as long as we are told and ask again.
async function askPatiently(ask) {
  let res = await ask();
  for (let turn = 0; turn < PLAY_TURNS_MAX && res.status === 429; turn += 1) {
    const seconds = Math.min(PLAY_WAIT_MAX_S, res.retryAfter ?? PLAY_WAIT_MAX_S);
    await new Promise((resolve) => { setTimeout(resolve, seconds * 1000); });
    res = await ask();
  }
  return res;
}

function classifyPlayResponse(res) {
  if (res.status === 409 && res.error === 'search_busy') return { ok: false, status: 409, busy: true, error: 'search_busy' };
  if (!res.ok) return { ok: false, status: res.status ?? 0, notFound: res.status === 404 && res.error === 'unknown_title', away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
  const raw = res.data;
  if (!raw || typeof raw !== 'object') return { ok: false, error: 'bad_request' };
  if (raw.status === 'searching') return { ok: true, status: 'searching', playId: raw.id };
  if (raw.status === 'fetching') {
    const since = Number.isFinite(raw.since) ? raw.since : null;
    const progress = typeof raw.progress === 'number' && Number.isFinite(raw.progress)
      ? Math.max(0, Math.min(1, raw.progress))
      : null;
    return { ok: true, status: 'fetching', playId: raw.id, since, progress, instead: typeof raw.instead === 'string' ? raw.instead : null };
  }
  if (raw.status === 'cancelled') return { ok: true, status: 'cancelled', playId: raw.id };
  if (raw.status === 'none') return { ok: true, status: 'none', playId: raw.id };
  if (NOT_PLAYABLE_REASONS.has(raw.status) || (raw.status === 'failed' && NOT_PLAYABLE_REASONS.has(raw.reason))) {
    return { ok: true, status: 'not_playable', playId: raw.id, reason: raw.reason ?? raw.status };
  }
  if (raw.status === 'failed') return { ok: true, status: 'failed', playId: raw.id, reason: raw.reason ?? 'no_streams' };
  if (raw.status === 'ready') return { ok: true, status: 'ready', playId: raw.id, data: normalizePlayReady(raw) };
  return { ok: false, error: 'bad_request' };
}

// Service client -------------------------------------------------------------

let stopListenersCleanup = null;

// "Too busy" and "took too long" are worth another try; any other no stays a no.
const isRefused = (status) => status >= 400 && status < 500 && status !== 408 && status !== 429;

export function createServiceSource() {
  resetSentMarks();
  if (stopListenersCleanup) {
    stopListenersCleanup();
    stopListenersCleanup = null;
  }
  const savedDevice = readStorage(DEVICE_KEY);
  let token = typeof savedDevice?.token === 'string' && savedDevice.token ? savedDevice.token : null;
  let household = typeof savedDevice?.household === 'string' ? savedDevice.household : null;
  let images = cleanImages(savedDevice?.images);
  let away = false;
  let hasAnswered = false; // since this page began

  const knownTitles = new Map();
  const knownChannels = new Map();
  const mem = new Map(); // in-memory cache of raw payloads, so repeated reads never parse JSON
  const searchMem = new Map(); // in-memory recent search results for instant Back from a film
  const SEARCH_MEM_MAX = 16;
  const titleOrder = []; // LRU order of cached title keys in localStorage
  const settingsEpoch = new Map(); // prevents an in-flight GET /api/settings from overwriting a newer PUT
  const settingsInFlight = new Map();
  const snapshots = new Map(); // rollback snapshots for optimistic save/unwatch
  const pendingUnwatch = new Set(); // `${profileId}:${titleId}` while DELETE /api/continue is in flight
  const pendingSave = new Map(); // `${profileId}:${titleId}` -> boolean while PUT/DELETE /api/saved is in flight
  const pendingChannelSave = new Map(); // `${profileId}:${channelId}` -> boolean while PUT/DELETE /api/live/{id}/saved is in flight
  const pendingWatched = new Map(); // `${profileId}:${titleId}` -> in-flight PUT /api/watched count
  const watchedEpoch = new Map(); // `${profileId}:${titleId}` -> monotonic version preventing stale GET overwrite
  const watchedPatch = new Map(); // `${profileId}:${titleId}` -> latest optimistic watched overlay
  const pendingDislike = new Map(); // `${profileId}:${titleId}` -> in-flight PUT /api/dislike count
  const dislikeEpoch = new Map(); // `${profileId}:${titleId}` -> monotonic version preventing stale GET overwrite
  const dislikeState = new Map(); // `${profileId}:${titleId}` -> boolean optimistic dislike overlay
  const unauthorizedListeners = new Set();
  const statusListeners = new Set();
  const staleListeners = new Set();
  let lastStaleAt = 0;
  let homeCountry = null;

  // What a newer service can do and an older one cannot: none of it shows until the service itself names it.
  const LEARNED = ['watched', 'history', 'shown', 'dislike', 'diary', 'elsewhere', 'reject_once', 'place', 'find', 'next', 'keep', 'lists', 'tracks'];
  const capabilities = { play: true, files: true, parts: true, save: true, liveTv: false, unwatch: true, download: true, watched: false, history: false, shown: false, dislike: false, diary: false, elsewhere: false, reject_once: false, place: false, find: false, next: false, keep: false, lists: false, tracks: false, trailers: true };

  const syncLiveCapability = (flag) => {
    if (typeof flag === 'boolean') capabilities.liveTv = flag;
  };
  const syncHealthCapabilities = (rawHealth) => {
    const list = Array.isArray(rawHealth?.can) ? rawHealth.can : [];
    for (const name of LEARNED) capabilities[name] = list.includes(name);
    capabilities.trailers = rawHealth?.trailers !== false; // only a service without trailers says anything about them
  };
  // Only what Couch suggests loses the title. What somebody started or saved himself stays where it is.
  const isOwnRow = (r) => /^(continue|saved$|list_)/.test(r.name?.key ?? r.id ?? '');
  const stripDislikedFromRaw = (raw, dropSet) => {
    if (!raw || !dropSet?.size) return raw;
    const copy = { ...raw };
    const own = new Set();
    if (Array.isArray(copy.rows)) {
      copy.rows = copy.rows
        .map((r) => {
          if (!Array.isArray(r.titles)) return r;
          if (isOwnRow(r)) { r.titles.forEach((id) => own.add(id)); return r; }
          return { ...r, titles: r.titles.filter((id) => !dropSet.has(id)) };
        })
        .filter((r) => !Array.isArray(r.titles) || r.titles.length > 0);
    }
    if (Array.isArray(copy.featured)) copy.featured = copy.featured.filter((id) => !dropSet.has(id));
    if (copy.hero && typeof copy.hero === 'object' && dropSet.has(copy.hero.id) && !own.has(copy.hero.id)) copy.hero = null;
    if (Array.isArray(copy.picks)) copy.picks = copy.picks.filter((id) => !dropSet.has(id));
    return copy;
  };
  const activeDislikedIds = (profileId, epochsBefore = null) => {
    const prefix = `${profileId}:`;
    const drop = new Set();
    for (const [k, on] of dislikeState) {
      if (!on || !k.startsWith(prefix)) continue;
      const active = (pendingDislike.get(k) ?? 0) > 0 || (epochsBefore ? (dislikeEpoch.get(k) ?? 0) !== (epochsBefore.get(k) ?? 0) : true);
      if (active) drop.add(k.slice(prefix.length));
    }
    return drop;
  };
  const noticeHomeCountry = (rawHome) => {
    const row = Array.isArray(rawHome?.rows) ? rawHome.rows.find((r) => (r?.name?.key === 'streaming_in_country' || r?.name?.key === 'top_in_country') && r.name?.values?.country) : null;
    if (row) homeCountry = String(row.name.values.country).toLowerCase();
  };

  const cacheKey = (suffix) => (household ? `${CACHE_PREFIX}${household}:${suffix}` : null);

  function setAway(next) {
    if (away === next) return;
    away = next;
    for (const fn of statusListeners) fn(away);
  }

  function keepDevice(next) {
    token = next?.token ?? null;
    household = next?.household ?? null;
    images = cleanImages(next?.images);
    if (token) writeStorage(DEVICE_KEY, { token, household, images });
    else removeStorage(DEVICE_KEY);
  }

  function readCache(suffix) {
    const key = cacheKey(suffix);
    if (!key) return null;
    if (mem.has(key)) return mem.get(key);
    const parsed = readStorage(key);
    if (parsed !== null) mem.set(key, parsed);
    return parsed;
  }

  function writeCache(suffix, raw) {
    const key = cacheKey(suffix);
    if (!key) return;
    mem.set(key, raw);
    writeStorage(key, raw);
  }

  function dropCache(suffix) {
    const key = cacheKey(suffix);
    if (!key) return;
    mem.delete(key);
    removeStorage(key);
  }

  function writeTitleCache(suffix, raw) {
    const key = cacheKey(suffix);
    if (!key) return;
    mem.set(key, raw);
    const existing = titleOrder.indexOf(key);
    if (existing >= 0) titleOrder.splice(existing, 1);
    titleOrder.push(key);
    while (titleOrder.length > TITLE_CACHE_MAX) {
      const oldest = titleOrder.shift();
      removeStorage(oldest);
    }
    writeStorage(key, raw);
  }

  function dropSession() {
    const prev = household;
    keepDevice(null);
    mem.clear();
    searchMem.clear();
    knownTitles.clear();
    knownChannels.clear();
    titleOrder.length = 0;
    snapshots.clear();
    pendingUnwatch.clear();
    pendingSave.clear();
    pendingChannelSave.clear();
    pendingWatched.clear();
    watchedEpoch.clear();
    watchedPatch.clear();
    pendingDislike.clear();
    dislikeEpoch.clear();
    dislikeState.clear();
    capabilities.liveTv = false;
    for (const name of LEARNED) capabilities[name] = false;
    homeCountry = null;
    clearCachesFor(prev);
    clearLocalPlaces();
    clearPendingStops();
  }

  function clearPageCaches() {
    const keep = cacheKey('profiles');
    const keepLangs = cacheKey('languages');
    const keepHealth = cacheKey('health');
    for (const k of [...mem.keys()]) {
      if (k !== keep && k !== keepLangs && k !== keepHealth) mem.delete(k);
    }
    searchMem.clear();
    titleOrder.length = 0;
    if (!household) return;
    const prefix = `${CACHE_PREFIX}${household}:`;
    try {
      if (typeof localStorage.length === 'number' && localStorage.key) {
        const toDrop = [];
        for (let i = 0; i < localStorage.length; i++) {
          const k = localStorage.key(i);
          if (k && k.startsWith(prefix) && k !== keep && k !== keepLangs && k !== keepHealth) toDrop.push(k);
        }
        for (const k of toDrop) localStorage.removeItem(k);
      }
    } catch { /* ignore */ }
  }

  function handleUnauthorized() {
    if (!token) return;
    dropSession();
    setAway(false);
    for (const fn of [...unauthorizedListeners]) fn();
  }

  async function request(path, { method = 'GET', body, auth = true, signal, keepalive = false, quiet = false, ignoreUnauthorized = false, wait = ANSWER_WAIT_MS } = {}) {
    const url = apiUrl(path);
    if (!url) return { ok: false, error: 'bad_request' };
    const usedToken = auth ? token : null;
    const headers = {};
    if (usedToken) headers.Authorization = `Bearer ${usedToken}`;
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    const init = {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
      signal,
    };
    if (keepalive) init.keepalive = true;
    const limit = !signal && typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (limit) init.signal = limit.signal;
    const started = Date.now();
    // A question nobody answers is given up on: the line may have died without anybody saying so.
    let isLate = false;
    let timer = null;
    const late = new Promise((resolve, reject) => {
      timer = setTimeout(() => {
        isLate = true;
        reject(new Error('no answer'));
        limit?.abort();
      }, wait);
    });
    let response;
    let elapsed = 0;
    let data = null;
    try {
      try {
        response = await Promise.race([fetch(url, init), late]);
      } catch (err) {
        if (!keepalive || isLate) throw err;
        delete init.keepalive; // Older Chromium 56 may reject keepalive in fetch options; retry without it.
        response = await Promise.race([fetch(url, init), late]);
      }
      elapsed = Date.now() - started;
      data = await Promise.race([response.json().catch(() => null), late]);
    } catch (err) {
      if (err?.name === 'AbortError' && !isLate) return { aborted: true };
      noteApiCall(path, 0, Date.now() - started, false, isLate ? 'no_answer' : 'network');
      if (!quiet) setAway(true);
      return { away: true };
    } finally {
      if (!isLate) clearTimeout(timer);
    }
    if (response.status === 401) {
      noteApiCall(path, 401, elapsed, false, data?.error ?? 'unknown_device');
      if (auth && !ignoreUnauthorized && usedToken && usedToken === token) handleUnauthorized();
      return { status: 401, error: data?.error ?? 'unknown_device', unauthorized: true };
    }
    if (response.status === 503 && data?.error === 'not_ready') {
      noteApiCall(path, 503, elapsed, false, 'not_ready');
      if (!quiet) setAway(false);
      const hdr = response.headers?.get?.('Retry-After');
      return { status: 503, error: 'not_ready', notReady: true, retryAfter: hdr ? parseRetryAfter(hdr) : null };
    }
    if (response.status >= 500) {
      noteApiCall(path, response.status, elapsed, false, data?.error ?? 'internal');
      if (!quiet) setAway(true);
      return { status: response.status, error: data?.error ?? 'internal', away: true };
    }
    const firstAnswer = !hasAnswered;
    hasAnswered = true;
    if (!quiet || (firstAnswer && away)) setAway(false);
    if (!response.ok) {
      noteApiCall(path, response.status, elapsed, false, data?.error ?? 'bad_request');
      return {
        status: response.status,
        error: data?.error ?? 'bad_request',
        retryAfter: response.status === 429 ? parseRetryAfter(response.headers?.get?.('Retry-After')) : null,
      };
    }
    noteApiCall(path, response.status, elapsed, true, null);
    return { ok: true, status: response.status, data };
  }

  let flushingStops = false;
  const inFlightStops = new Set();

  async function flushPendingStops() {
    if (!token || flushingStops) return;
    const initial = readPendingStops();
    if (!initial.length) return;
    flushingStops = true;
    try {
      for (const item of initial) {
        if (!token) break;
        if (inFlightStops.has(item.id)) continue;
        if (isReportStale(item.key, item.t)) {
          dropPendingStop(item.id);
          continue;
        }
        if (!readPendingStops().some((x) => x.id === item.id)) continue;
        inFlightStops.add(item.id);
        let res;
        try {
          res = await request(`/api/play/${encodeURIComponent(item.playId)}/report?profile=${encodeURIComponent(item.profileId)}`, {
            method: 'POST',
            body: item.body,
            quiet: true,
          });
        } finally {
          inFlightStops.delete(item.id);
        }
        if (res.ok) {
          dropPendingStop(item.id);
          noteReportSent(item.key, item.t);
        } else if (isRefused(res.status)) {
          dropPendingStop(item.id);
        } else {
          break;
        }
      }
    } finally {
      flushingStops = false;
    }
  }

  const onOnline = () => { flushPendingStops(); };
  const onVisible = () => { if (typeof document !== 'undefined' && document.visibilityState === 'visible') flushPendingStops(); };
  const addWin = typeof globalThis.addEventListener === 'function' ? globalThis.addEventListener : null;
  const removeWin = typeof globalThis.removeEventListener === 'function' ? globalThis.removeEventListener : null;
  const doc = typeof document !== 'undefined' ? document : null;
  if (addWin) addWin('online', onOnline);
  if (doc?.addEventListener) doc.addEventListener('visibilitychange', onVisible);
  stopListenersCleanup = () => {
    if (removeWin) removeWin('online', onOnline);
    if (doc?.removeEventListener) doc.removeEventListener('visibilitychange', onVisible);
  };

  // Hydrate cached languages and liveTv flag right away if available.
  const initialLangs = readCache('languages');
  if (Array.isArray(initialLangs)) setTongues(initialLangs);
  const initialProfiles = readCache('profiles');
  if (initialProfiles) syncLiveCapability(initialProfiles.has_live_tv);
  const initialHealth = readCache('health');
  if (initialHealth) syncHealthCapabilities(initialHealth);

  const self = {
    isDemo: false,
    capabilities,
    can(feature) { return Boolean(this.capabilities[feature]); },
    isConnected: () => Boolean(token),
    isAway: () => away,
    hasAnswered: () => hasAnswered,
    noteAway() {
      setAway(true);
    },
    noteOnline() {
      setAway(false);
      flushPendingStops();
    },
    subtitleHeaders(url) {
      return token && isOwnServicePath(url) ? { Authorization: `Bearer ${token}` } : {};
    },
    householdId: () => household,
    imagesPrefix: () => images,
    title: (id) => knownTitles.get(id) ?? null,
    channel: (id) => knownChannels.get(id) ?? null,
    knownChannels: () => [...knownChannels.values()],
    picture: (size, file) => pictureUrl(images, size, file),

    onUnauthorized(fn) {
      unauthorizedListeners.add(fn);
      return () => unauthorizedListeners.delete(fn);
    },
    onStatus(fn) {
      statusListeners.add(fn);
      return () => statusListeners.delete(fn);
    },
    onStalePicture(fn) {
      staleListeners.add(fn);
      return () => staleListeners.delete(fn);
    },
    // When a picture on a remembered page 404s (service updated), refresh quietly at most once per cooldown.
    reportStalePicture() {
      if (!token) return;
      const now = Date.now();
      if (now - lastStaleAt < STALE_PICTURE_COOLDOWN_MS) return;
      lastStaleAt = now;
      for (const fn of [...staleListeners]) fn();
    },

    async connect(code, { name } = {}) {
      const payload = name ? { code, name } : { code };
      const res = await request('/api/connect', { method: 'POST', body: payload, auth: false });
      if (res.ok && res.data?.token) {
        const prev = household;
        if (prev && prev !== res.data.household) clearCachesFor(prev);
        mem.clear();
        knownTitles.clear();
        keepDevice({ token: res.data.token, household: res.data.household, images: res.data.images });
        return { ok: true, household: res.data.household, images };
      }
      if (res.status === 429) return { ok: false, error: 'too_many_requests', retryAfter: res.retryAfter ?? 5 };
      if (res.status === 409 && res.error === 'too_many_devices') return { ok: false, error: 'too_many_devices' };
      if (!res.away && res.error === 'wrong_code') return { ok: false, error: 'wrong_code' };
      return { ok: false, error: 'away' };
    },

    disconnect() {
      dropSession();
      clearAllCaches();
      setAway(false);
    },

    async disconnectDevice() {
      if (token) {
        await request('/api/disconnect', { method: 'POST', quiet: true, ignoreUnauthorized: true });
      }
      dropSession();
      clearAllCaches();
      setAway(false);
      return { ok: true };
    },

    cachedLanguages() {
      const raw = readCache('languages');
      return Array.isArray(raw) ? raw : null;
    },

    async languages() {
      const res = await request('/api/languages');
      if (!res.ok || !Array.isArray(res.data)) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      writeCache('languages', res.data);
      setTongues(res.data);
      return { ok: true, data: res.data };
    },

    cachedProfiles() {
      const raw = readCache('profiles');
      if (!raw) return null;
      if (raw.images) images = cleanImages(raw.images);
      syncLiveCapability(raw.has_live_tv);
      return normalizeProfiles(raw);
    },

    cachedHealth() {
      return readCache('health');
    },

    async health({ wait } = {}) {
      const res = await request('/api/health', { quiet: true, wait });
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      syncHealthCapabilities(res.data);
      writeCache('health', res.data);
      return { ok: true, data: res.data, can: Array.isArray(res.data?.can) ? [...res.data.can] : [] };
    },

    async profiles() {
      const res = await request('/api/profiles');
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      const prevImages = images;
      const nextImages = res.data?.images ? cleanImages(res.data.images) : images;
      if (res.data?.images || res.data?.household) {
        keepDevice({ token, household: res.data.household ?? household, images: nextImages });
      }
      // If the service's image prefix changed after an update, drop stale remembered pages cleanly.
      const imagesChanged = Boolean(prevImages && nextImages && prevImages !== nextImages);
      if (imagesChanged) clearPageCaches();
      syncLiveCapability(res.data?.has_live_tv);
      writeCache('profiles', res.data);
      return { ok: true, data: normalizeProfiles(res.data), imagesChanged, hasLiveTv: capabilities.liveTv };
    },

    cachedHome(profileId) {
      const raw = readCache(`home:${profileId}`);
      if (!raw) return null;
      syncLiveCapability(raw.has_live_tv);
      noticeHomeCountry(raw);
      return normalizeHome(raw, images, knownTitles, { canElsewhere: capabilities.elsewhere });
    },

    async home(profileId) {
      const prefix = `${profileId}:`;
      const epochsBefore = new Map();
      for (const [k, v] of watchedEpoch) if (k.startsWith(prefix)) epochsBefore.set(k, v);
      const dislikeEpochsBefore = new Map();
      for (const [k, v] of dislikeEpoch) if (k.startsWith(prefix)) dislikeEpochsBefore.set(k, v);
      const res = await request(`/api/home?profile=${encodeURIComponent(profileId)}`);
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), locked: res.error === 'locked_profile' };
      let raw = res.data;
      syncLiveCapability(raw?.has_live_tv);
      noticeHomeCountry(raw);
      if (raw && Array.isArray(raw.rows)) {
        const drop = new Set([...pendingUnwatch].filter((k) => k.startsWith(prefix)).map((k) => k.slice(prefix.length)));
        for (const [k, patch] of watchedPatch) {
          if (!k.startsWith(prefix)) continue;
          const active = (pendingWatched.get(k) ?? 0) > 0 || (watchedEpoch.get(k) ?? 0) !== (epochsBefore.get(k) ?? 0);
          if (!active) continue;
          const tid = k.slice(prefix.length);
          if (patch.removeContinue) drop.add(tid);
          if (patch.isWatched !== null && raw.titles?.[tid]) raw.titles[tid] = { ...raw.titles[tid], is_watched: Boolean(patch.isWatched) };
        }
        if (drop.size) {
          raw.rows = raw.rows.map((r) => (r.id === 'continue' || r.name?.key === 'continue_watching'
            ? { ...r, titles: (r.titles ?? []).filter((id) => !drop.has(id)) } : r)).filter((r) => r.titles?.length);
          if (raw.titles) for (const id of drop) if (raw.titles[id]) delete raw.titles[id].place;
        }
        const dislikedDrop = activeDislikedIds(profileId, dislikeEpochsBefore);
        if (dislikedDrop.size) raw = stripDislikedFromRaw(raw, dislikedDrop);
      }
      if (raw) raw.kept_at = Date.now();
      writeCache(`home:${profileId}`, raw);
      return { ok: true, data: normalizeHome(raw, images, knownTitles, { canElsewhere: capabilities.elsewhere }) };
    },

    cachedTitle(profileId, id, season) {
      const key = season ? `title:${profileId}:${id}:${season}` : `title:${profileId}:${id}`;
      const raw = readCache(key);
      return raw ? normalizeTitleDetail(raw, images, knownTitles) : null;
    },

    // Only where somebody is in a title. Its pictures are not taken over: without internet the phone shows its own.
    cachedTitleState(profileId, id) {
      const raw = readCache(`title:${profileId}:${id}`);
      return raw ? { ...normalizeTitleDetail(raw, images, new Map()), keptAt: raw.kept_at ?? 0 } : null;
    },

    async titleDetail(profileId, id, season) {
      const wKey = `${profileId}:${id}`;
      const epochBefore = watchedEpoch.get(wKey) ?? 0;
      const dislikeEpochBefore = dislikeEpoch.get(wKey) ?? 0;
      const qs = season ? `?profile=${encodeURIComponent(profileId)}&season=${encodeURIComponent(season)}` : `?profile=${encodeURIComponent(profileId)}`;
      const res = await request(`/api/title/${encodeURIComponent(id)}${qs}`);
      if (!res.ok) {
        return {
          ok: false,
          notFound: res.status === 404 && res.error === 'unknown_title',
          notReady: Boolean(res.notReady),
          retryAfter: res.retryAfter ?? null,
          away: Boolean(res.away),
          unauthorized: Boolean(res.unauthorized),
        };
      }
      const raw = res.data;
      if (raw) {
        if (pendingSave.has(wKey)) raw.is_saved = pendingSave.get(wKey);
        if (pendingUnwatch.has(wKey) && raw.title) delete raw.title.place;
        if (((pendingWatched.get(wKey) ?? 0) > 0 || (watchedEpoch.get(wKey) ?? 0) !== epochBefore) && watchedPatch.has(wKey)) {
          const p = watchedPatch.get(wKey);
          if (p.isWatched !== null) raw.is_watched = Boolean(p.isWatched);
          if (p.removeContinue && raw.title) delete raw.title.place;
          if (p.episodes && Array.isArray(raw.episodes)) {
            raw.episodes = raw.episodes.map((ep) => ({ ...ep, is_watched: p.episodes.has(`${ep.season}/${ep.episode}`) }));
          }
        }
        if (((pendingDislike.get(wKey) ?? 0) > 0 || (dislikeEpoch.get(wKey) ?? 0) !== dislikeEpochBefore) && dislikeState.has(wKey)) {
          raw.is_disliked = Boolean(dislikeState.get(wKey));
        } else if (typeof raw.is_disliked === 'boolean') {
          if (raw.is_disliked) dislikeState.set(wKey, true);
          else dislikeState.delete(wKey);
        }
        if (Array.isArray(raw.similar)) {
          const drop = activeDislikedIds(profileId);
          if (drop.size) raw.similar = raw.similar.filter((sid) => !drop.has(sid));
        }
        raw.kept_at = Date.now();
      }
      const detail = normalizeTitleDetail(raw, images, knownTitles);
      writeTitleCache(`title:${profileId}:${id}`, raw);
      if (detail.season) writeTitleCache(`title:${profileId}:${id}:${detail.season}`, raw);
      return { ok: true, data: detail };
    },

    cachedSearch(profileId) {
      const raw = readCache(`search:${profileId}`);
      return raw ? normalizeSearch(raw, images, knownTitles) : null;
    },

    cachedSearchResult(profileId, key) {
      if (!profileId || !key) return null;
      return searchMem.get(`${profileId}:${key}`) ?? null;
    },

    rememberSearchResult(profileId, key, entry) {
      if (!profileId || !key || !entry) return;
      const fullKey = `${profileId}:${key}`;
      searchMem.delete(fullKey);
      searchMem.set(fullKey, entry);
      while (searchMem.size > SEARCH_MEM_MAX) searchMem.delete(searchMem.keys().next().value);
    },

    async search(profileId, { q, genre, word, quick } = {}, { signal, quiet = false } = {}) {
      const params = new URLSearchParams({ profile: profileId });
      if (word) params.set('word', String(word));
      else if (q) params.set('q', q.slice(0, 100));
      else if (genre) params.set('genre', genre);
      if (quick && (word || q)) params.set('quick', '1');
      const res = await request(`/api/search?${params}`, { signal, quiet });
      if (res.aborted) return { ok: false, aborted: true };
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      if (!q && !genre && !word) writeCache(`search:${profileId}`, res.data);
      return { ok: true, data: normalizeSearch(res.data, images, knownTitles, { isQuery: Boolean(q || genre || word) }) };
    },

    cachedSaved(profileId) {
      const raw = readCache(`saved:${profileId}`);
      return raw ? normalizeSaved(raw, images, knownTitles) : null;
    },

    async saved(profileId) {
      const prefix = `${profileId}:`;
      const dislikeEpochsBefore = new Map();
      for (const [k, v] of dislikeEpoch) if (k.startsWith(prefix)) dislikeEpochsBefore.set(k, v);
      const res = await request(`/api/saved?profile=${encodeURIComponent(profileId)}`);
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      let raw = res.data;
      const dislikedDrop = activeDislikedIds(profileId, dislikeEpochsBefore);
      if (dislikedDrop.size) raw = stripDislikedFromRaw(raw, dislikedDrop);
      writeCache(`saved:${profileId}`, raw);
      return { ok: true, data: normalizeSaved(raw, images, knownTitles) };
    },

    // Finds all cached title suffixes for a profile & title (both base and season-specific).
    // Optimistic cache update for PUT/DELETE /api/saved/{id} with clean rollback if refused.
    optimisticSave(profileId, titleId, on) {
      const snapKey = `save:${profileId}:${titleId}`;
      const baseSuffix = `title:${profileId}:${titleId}`;
      const prefix = cacheKey(baseSuffix);
      const titleSnaps = [];
      if (prefix) {
        for (const [k, raw] of [...mem]) {
          if ((k === prefix || k.startsWith(`${prefix}:`)) && raw) {
            const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
            titleSnaps.push([suffix, JSON.parse(JSON.stringify(raw))]);
            writeTitleCache(suffix, { ...raw, is_saved: Boolean(on) });
          }
        }
      }
      const prevSaved = readCache(`saved:${profileId}`);
      snapshots.set(snapKey, {
        titles: titleSnaps,
        saved: prevSaved ? JSON.parse(JSON.stringify(prevSaved)) : null,
      });
      if (prevSaved && Array.isArray(prevSaved.rows)) {
        const rows = prevSaved.rows.map((r) => ({ ...r, titles: Array.isArray(r.titles) ? [...r.titles] : [] }));
        const savedRow = rows.find((r) => r.id === 'saved' || r.name?.key === 'saved');
        const listKeys = new Set(['saved', 'list_movies', 'list_series', 'list_soon']);
        if (on) {
          const t = knownTitles.get(titleId);
          const targetKey = t?.outOn ? 'list_soon' : t?.kind === 'series' ? 'list_series' : 'list_movies';
          const targetRow = savedRow ?? rows.find((r) => r.name?.key === targetKey || r.id === targetKey);
          if (targetRow && !targetRow.titles.includes(titleId)) targetRow.titles.unshift(titleId);
        } else {
          for (const r of rows) {
            if (listKeys.has(r.name?.key) || listKeys.has(r.id)) {
              r.titles = r.titles.filter((id) => id !== titleId);
            }
          }
        }
        const filtered = rows.filter((r) => r.titles.length > 0 && (on || r.id !== `saved-${titleId}`));
        writeCache(`saved:${profileId}`, { ...prevSaved, rows: filtered });
      }
    },

    rollbackSave(profileId, titleId) {
      const snapKey = `save:${profileId}:${titleId}`;
      const snap = snapshots.get(snapKey);
      snapshots.delete(snapKey);
      if (!snap) return;
      for (const [suffix, raw] of snap.titles ?? []) writeTitleCache(suffix, raw);
      if (snap.saved) writeCache(`saved:${profileId}`, snap.saved);
    },

    async save(profileId, titleId, on) {
      const key = `${profileId}:${titleId}`;
      pendingSave.set(key, Boolean(on));
      const method = on ? 'PUT' : 'DELETE';
      let res;
      try {
        res = await request(`/api/saved/${encodeURIComponent(titleId)}?profile=${encodeURIComponent(profileId)}`, { method });
      } finally {
        pendingSave.delete(key);
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      snapshots.delete(`save:${profileId}:${titleId}`);
      return { ok: true, isSaved: Boolean(res.data?.is_saved ?? on) };
    },

    // Optimistic cache update for DELETE /api/continue/{id} with clean rollback if refused.
    optimisticUnwatch(profileId, titleId) {
      const snapKey = `unwatch:${profileId}:${titleId}`;
      const prevHome = readCache(`home:${profileId}`);
      const baseSuffix = `title:${profileId}:${titleId}`;
      const prefix = cacheKey(baseSuffix);
      const titleSnaps = [];
      if (prefix) {
        for (const [k, raw] of [...mem]) {
          if ((k === prefix || k.startsWith(`${prefix}:`)) && raw) {
            const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
            titleSnaps.push([suffix, JSON.parse(JSON.stringify(raw))]);
            const copy = { ...raw };
            if (copy.title) {
              copy.title = { ...copy.title };
              delete copy.title.place;
            }
            writeTitleCache(suffix, copy);
          }
        }
      }
      const prevSaved = readCache(`saved:${profileId}`);
      snapshots.set(snapKey, {
        home: prevHome ? JSON.parse(JSON.stringify(prevHome)) : null,
        saved: prevSaved ? JSON.parse(JSON.stringify(prevSaved)) : null,
        titles: titleSnaps,
      });
      if (prevHome && Array.isArray(prevHome.rows)) {
        const rows = prevHome.rows.map((r) => {
          if (r.id !== 'continue' && r.name?.key !== 'continue_watching') return r;
          return { ...r, titles: (Array.isArray(r.titles) ? r.titles : []).filter((id) => id !== titleId) };
        }).filter((r) => r.titles.length > 0);
        const titles = prevHome.titles ? { ...prevHome.titles } : {};
        if (titles[titleId]) {
          const copy = { ...titles[titleId] };
          delete copy.place;
          titles[titleId] = copy;
        }
        writeCache(`home:${profileId}`, { ...prevHome, rows, titles });
      }
      if (prevSaved && Array.isArray(prevSaved.rows)) {
        const rows = prevSaved.rows.map((r) => {
          if (r.id !== 'list_started' && r.name?.key !== 'list_started') return r;
          return { ...r, titles: (Array.isArray(r.titles) ? r.titles : []).filter((id) => id !== titleId) };
        }).filter((r) => r.titles.length > 0);
        writeCache(`saved:${profileId}`, { ...prevSaved, rows });
      }
    },

    rollbackUnwatch(profileId, titleId) {
      const snapKey = `unwatch:${profileId}:${titleId}`;
      const snap = snapshots.get(snapKey);
      snapshots.delete(snapKey);
      if (!snap) return;
      if (snap.home) writeCache(`home:${profileId}`, snap.home);
      if (snap.saved) writeCache(`saved:${profileId}`, snap.saved);
      for (const [suffix, raw] of snap.titles ?? []) writeTitleCache(suffix, raw);
    },

    async unwatch(profileId, titleId) {
      const key = `${profileId}:${titleId}`;
      pendingUnwatch.add(key);
      let res;
      try {
        res = await request(`/api/continue/${encodeURIComponent(titleId)}?profile=${encodeURIComponent(profileId)}`, { method: 'DELETE' });
      } finally {
        pendingUnwatch.delete(key);
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      snapshots.delete(`unwatch:${profileId}:${titleId}`);
      return { ok: true, removed: Boolean(res.data?.removed ?? true) };
    },

    cachedPick(profileId) {
      const raw = readCache(`pick:${profileId}`);
      return raw ? normalizePick(raw, images, knownTitles) : null;
    },

    async pick(profileId) {
      const prefix = `${profileId}:`;
      const dislikeEpochsBefore = new Map();
      for (const [k, v] of dislikeEpoch) if (k.startsWith(prefix)) dislikeEpochsBefore.set(k, v);
      const res = await request(`/api/pick?profile=${encodeURIComponent(profileId)}`);
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      let raw = res.data;
      const dislikedDrop = activeDislikedIds(profileId, dislikeEpochsBefore);
      if (dislikedDrop.size) raw = stripDislikedFromRaw(raw, dislikedDrop);
      writeCache(`pick:${profileId}`, raw);
      return { ok: true, data: normalizePick(raw, images, knownTitles) };
    },

    async settings(profileId) {
      if ((settingsInFlight.get(profileId) ?? 0) > 0) return { ok: false, stale: true };
      const epoch = settingsEpoch.get(profileId) ?? 0;
      const res = await request(`/api/settings?profile=${encodeURIComponent(profileId)}`);
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      if ((settingsEpoch.get(profileId) ?? 0) !== epoch || (settingsInFlight.get(profileId) ?? 0) > 0) return { ok: false, stale: true };
      return { ok: true, data: { options: optionsFromApi(res.data), face: res.data?.face ?? null } };
    },

    async saveSettings(profileId, options, face) {
      const epoch = (settingsEpoch.get(profileId) ?? 0) + 1;
      settingsEpoch.set(profileId, epoch);
      settingsInFlight.set(profileId, (settingsInFlight.get(profileId) ?? 0) + 1);
      const body = optionsToApi(options, face);
      let res;
      try {
        res = await request(`/api/settings?profile=${encodeURIComponent(profileId)}`, { method: 'PUT', body });
      } finally {
        settingsInFlight.set(profileId, Math.max(0, (settingsInFlight.get(profileId) ?? 1) - 1));
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      if ((settingsEpoch.get(profileId) ?? 0) !== epoch) return { ok: false, stale: true };
      const cached = readCache('profiles');
      if (cached && Array.isArray(cached.profiles)) {
        const entry = cached.profiles.find((p) => p.id === profileId);
        if (entry) { entry.settings = res.data; writeCache('profiles', cached); }
      }
      return { ok: true, data: { options: optionsFromApi(res.data), face: res.data?.face ?? null } };
    },

    // Playing endpoints ------------------------------------------------------

    async nextEpisode(profileId, id, season, episode) {
      const params = new URLSearchParams({ profile: profileId, season: String(season), episode: String(episode) });
      const res = await request(`/api/next/${encodeURIComponent(id)}?${params}`, { quiet: true });
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      return { ok: true, data: normalizeNext(res.data, images) };
    },

    async choice(profileId, id) {
      const res = await request(`/api/choice/${encodeURIComponent(id)}?profile=${encodeURIComponent(profileId)}`, { quiet: true });
      if (!res.ok) return { ok: false, data: {} };
      return { ok: true, data: normalizeChoice(res.data) };
    },

    async saveChoice(profileId, id, choice) {
      const body = {};
      if (choice.audio) body.audio = choice.audio;
      if (typeof choice.subtitlesOn === 'boolean') body.subtitles_on = choice.subtitlesOn;
      if (choice.subtitle) body.subtitle = choice.subtitle;
      const res = await request(`/api/choice/${encodeURIComponent(id)}?profile=${encodeURIComponent(profileId)}`, { method: 'PUT', body, quiet: true });
      if (!res.ok) return { ok: false };
      return { ok: true, data: normalizeChoice(res.data) };
    },

    async playStart(profileId, route, { early = false, refresh = false, canPlay = null, from = null, keep = false, file = null, kept = false, quiet = null } = {}) {
      // An older service refuses the whole question when there is a word in it that it does not know.
      const abilities = canPlay && { ...canPlay };
      if (abilities && !capabilities.tracks) delete abilities.tracks;
      let body;
      let isQuiet;
      if (kept) {
        body = { kept: true };
        if (route.s != null && route.e != null) {
          body.season = Number(route.s);
          body.episode = Number(route.e);
        }
        isQuiet = quiet ?? true;
      } else if (keep) {
        body = { keep: true };
        if (route.s != null && route.e != null) {
          body.season = Number(route.s);
          body.episode = Number(route.e);
        }
        if (abilities) body.can_play = abilities;
        if (file) body.file = String(file);
        isQuiet = quiet ?? Boolean(file);
      } else {
        body = { early: Boolean(early), refresh: Boolean(refresh) };
        if (route.s != null && route.e != null) {
          body.season = Number(route.s);
          body.episode = Number(route.e);
        }
        if (abilities) body.can_play = abilities;
        const origin = from || route.from;
        if (capabilities.shown && !early && origin && origin.row) {
          body.from = { row: String(origin.row), at: Math.max(0, Number(origin.at) || 0) };
        }
        isQuiet = quiet ?? Boolean(early);
      }
      const ask = () => request(`/api/play/${encodeURIComponent(route.id)}?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body,
        quiet: isQuiet,
      });
      return classifyPlayResponse(await (early || kept ? ask() : askPatiently(ask)));
    },

    async sendPlaces(profileId, places) {
      if (!token || !profileId || !Array.isArray(places) || !places.length) return { ok: true, taken: 0, older: 0 };
      const res = await request(`/api/places?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: { places },
        quiet: true,
      });
      if (!res.ok) return { ok: false, status: res.status ?? 0, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      return { ok: true, taken: res.data?.taken ?? 0, older: res.data?.older ?? 0 };
    },

    // quiet: false says at the top of the page whether Couch can be reached.
    async playPoll(profileId, playId, { quiet = true } = {}) {
      const res = await askPatiently(() => request(`/api/play/${encodeURIComponent(playId)}?profile=${encodeURIComponent(profileId)}`, { quiet }));
      return classifyPlayResponse(res);
    },

    async playCancel(profileId, playId) {
      if (!playId) return { ok: true };
      const res = await request(`/api/play/${encodeURIComponent(playId)}?profile=${encodeURIComponent(profileId)}`, { method: 'DELETE', quiet: true });
      return { ok: Boolean(res.ok) };
    },

    async playChoose(profileId, playId, fileId) {
      const res = await askPatiently(() => request(`/api/play/${encodeURIComponent(playId)}/choose?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: { file: fileId },
      }));
      return classifyPlayResponse(res);
    },

    // `once`: leave the file out of this play only. Without it, it is never chosen by itself again.
    async playReject(profileId, playId, fileId, { once = false } = {}) {
      const res = await askPatiently(() => request(`/api/play/${encodeURIComponent(playId)}/reject?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: { ...(fileId && { file: fileId }), ...(once && { once: true }) },
      }));
      return classifyPlayResponse(res);
    },

    async playCheck(profileId, playId, { file } = {}) {
      if (!playId) return { ok: false, error: 'bad_request' };
      const res = await askPatiently(() => request(`/api/play/${encodeURIComponent(playId)}/check?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: file ? { file } : {},
        quiet: true,
      }));
      return classifyPlayResponse(res);
    },

    // Prepares one other ready version quietly without changing what is on.
    async playNext(profileId, playId, { file = null } = {}) {
      if (!playId || !profileId || !capabilities.next) return { ok: false, unsupported: true };
      const res = await request(`/api/play/${encodeURIComponent(playId)}/next?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: file ? { file } : {},
        quiet: true,
      });
      if (res.status === 404 && res.error === 'unknown_call') {
        capabilities.next = false;
        return { ok: false, unsupported: true };
      }
      return classifyPlayResponse(res);
    },

    async sendDiary(payload, { keepalive = false } = {}) {
      if (!token) return { ok: false, unauthorized: true };
      if (!capabilities.diary) return { ok: false, status: 0 }; // an older service: the logbook waits on the device
      const res = await request('/api/diary', {
        method: 'POST',
        body: payload,
        keepalive,
        quiet: true,
        ignoreUnauthorized: true,
      });
      return { ok: Boolean(res.ok), status: res.status ?? 0, trouble: res.data?.trouble ?? null };
    },

    async playReport(profileId, playId, { event, positionMs, durationMs, isPaused, titleId = null, s = null, e = null }, { keepalive = false, queueStop = true } = {}) {
      if (!playId) return { ok: false };
      const body = { event, position_ms: Math.max(0, Math.round(positionMs || 0)) };
      if (Number.isFinite(durationMs) && durationMs > 0) body.duration_ms = Math.round(durationMs);
      if (typeof isPaused === 'boolean') body.is_paused = isPaused;
      const key = stopFilmKey(profileId, { titleId, s, e }, playId);
      const now = Date.now();
      if (event === 'stop' && queueStop) {
        // Store synchronously before the request so an offline tab close still retries next time.
        const queued = queuePendingStop({ profileId, playId, key, body }, now);
        inFlightStops.add(queued.id);
        let res;
        try {
          res = await request(`/api/play/${encodeURIComponent(playId)}/report?profile=${encodeURIComponent(profileId)}`, {
            method: 'POST',
            body,
            keepalive,
            quiet: true,
          });
        } finally {
          inFlightStops.delete(queued.id);
        }
        if (res.ok) {
          dropPendingStop(queued.id);
          noteReportSent(key, now);
        } else if (isRefused(res.status)) {
          dropPendingStop(queued.id);
        }
        return { ok: Boolean(res.ok), status: res.status ?? 0, error: res.error, away: Boolean(res.away) };
      }
      const res = await request(`/api/play/${encodeURIComponent(playId)}/report?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body,
        keepalive,
        quiet: true,
      });
      if (res.ok) noteReportSent(key, now);
      return { ok: Boolean(res.ok), status: res.status ?? 0, error: res.error, away: Boolean(res.away) };
    },

    flushPendingStops,

    // External WebVTT subtitle fetched with Authorization: Bearer <token>.
    // Only our own service paths (/api/ or /img/, never // or a scheme) may carry the token.
    // HTTP 422 means the subtitle file is wrong; 429/503/network error are temporary (never marked broken).
    async subtitle(url, { signal } = {}) {
      if (isKeptPath(url)) {
        const base = baseUrl();
        const localUrl = base ? `${base}${url}` : (typeof location !== 'undefined' && location.origin && location.origin !== 'null' ? `${location.origin}${url}` : url);
        let response;
        try {
          response = await fetch(localUrl, { method: 'GET', signal });
        } catch (err) {
          if (err?.name === 'AbortError') return { ok: false, aborted: true };
          return { ok: false, wrong: true };
        }
        if (!response.ok) return { ok: false, wrong: true, status: response.status };
        const text = await response.text();
        return { ok: true, text, isInTime: true };
      }
      const safeUrl = apiUrl(url);
      if (!safeUrl) return { ok: false, wrong: true };
      const headers = {};
      if (token) headers.Authorization = `Bearer ${token}`;
      const started = Date.now();
      let response;
      try {
        response = await fetch(safeUrl, { method: 'GET', headers, signal });
      } catch (err) {
        if (err?.name === 'AbortError') return { ok: false, aborted: true };
        noteApiCall(url, 0, Date.now() - started, false, 'network');
        return { ok: false, temporary: true, away: true, retryAfter: null };
      }
      const elapsed = Date.now() - started;
      if (response.status === 401) {
        noteApiCall(url, 401, elapsed, false, 'unauthorized');
        handleUnauthorized();
        return { ok: false, unauthorized: true };
      }
      if (response.status === 422 || response.status === 404 || response.status === 400) {
        noteApiCall(url, response.status, elapsed, false, 'subtitle_wrong');
        return { ok: false, wrong: true, status: response.status };
      }
      if (response.status === 429 || response.status === 503) {
        noteApiCall(url, response.status, elapsed, false, 'temporary');
        const hdr = response.headers?.get?.('Retry-After');
        return { ok: false, temporary: true, status: response.status, retryAfter: hdr ? parseRetryAfter(hdr) : null };
      }
      if (!response.ok) {
        noteApiCall(url, response.status, elapsed, false, 'subtitle_error');
        return { ok: false, temporary: true, away: true, status: response.status, retryAfter: null };
      }
      noteApiCall(url, response.status, elapsed, true, null);
      const text = await response.text();
      return { ok: true, text, isInTime: response.headers?.get?.('X-Couch-Timing') === 'right' };
    },

    // Drops cached language-dependent pages for a profile when its language changes.
    invalidateProfile(profileId) {
      for (const suffix of [`home:${profileId}`, `saved:${profileId}`, `pick:${profileId}`, `search:${profileId}`, `history:${profileId}`]) {
        dropCache(suffix);
      }
      const prefix = `${profileId}:`;
      for (const k of [...searchMem.keys()]) if (k.startsWith(prefix)) searchMem.delete(k);
    },

    // Watched, History, Shown and Why endpoints ------------------------------

    async setWatched(profileId, titleId, body) {
      const wKey = `${profileId}:${titleId}`;
      pendingWatched.set(wKey, (pendingWatched.get(wKey) ?? 0) + 1);
      let res;
      try {
        res = await request(`/api/watched/${encodeURIComponent(titleId)}?profile=${encodeURIComponent(profileId)}`, {
          method: 'PUT',
          body,
          quiet: true,
        });
      } finally {
        const left = (pendingWatched.get(wKey) ?? 1) - 1;
        if (left > 0) pendingWatched.set(wKey, left);
        else pendingWatched.delete(wKey);
      }
      if (res.status === 404 || res.status === 405 || res.status === 501) {
        capabilities.watched = false;
        return { ok: false, unsupported: true };
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      dropCache(`history:${profileId}`);
      return { ok: true, before: res.data?.before ?? null, data: res.data };
    },

    patchWatchedCache(profileId, titleId, { isWatched = null, episodes = null, removeContinue = false } = {}) {
      const wKey = `${profileId}:${titleId}`;
      watchedEpoch.set(wKey, (watchedEpoch.get(wKey) ?? 0) + 1);
      watchedPatch.set(wKey, { isWatched, episodes: episodes ? new Set(episodes) : null, removeContinue });
      const baseSuffix = `title:${profileId}:${titleId}`;
      const prefix = cacheKey(baseSuffix);
      if (prefix) {
        for (const [k, raw] of [...mem]) {
          if ((k === prefix || k.startsWith(`${prefix}:`)) && raw) {
            const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
            const copy = { ...raw };
            if (isWatched !== null) copy.is_watched = Boolean(isWatched);
            if (removeContinue && copy.title) {
              copy.title = { ...copy.title };
              delete copy.title.place;
            }
            if (episodes && Array.isArray(copy.episodes)) {
              copy.episodes = copy.episodes.map((ep) => ({
                ...ep,
                is_watched: episodes.has(`${ep.season}/${ep.episode}`),
              }));
            }
            writeTitleCache(suffix, copy);
          }
        }
      }
      if (removeContinue || isWatched !== null) {
        const prevHome = readCache(`home:${profileId}`);
        if (prevHome && Array.isArray(prevHome.rows)) {
          const rows = removeContinue
            ? prevHome.rows.map((r) => (r.id === 'continue' || r.name?.key === 'continue_watching'
              ? { ...r, titles: (Array.isArray(r.titles) ? r.titles : []).filter((id) => id !== titleId) } : r))
              .filter((r) => r.titles.length > 0)
            : prevHome.rows;
          let titles = prevHome.titles;
          if (isWatched !== null && titles?.[titleId]) {
            titles = { ...titles, [titleId]: { ...titles[titleId], is_watched: Boolean(isWatched) } };
          }
          writeCache(`home:${profileId}`, { ...prevHome, rows, titles });
        }
      }
    },

    // Optimistic per-profile cache update for PUT /api/dislike/{id}?profile= ("Not for me").
    // Strips the title from cached suggestions and similar lists; Continue watching, Saved and Search keep it.
    optimisticDislike(profileId, titleId, on) {
      const dKey = `${profileId}:${titleId}`;
      const snapKey = `dislike:${profileId}:${titleId}`;
      dislikeEpoch.set(dKey, (dislikeEpoch.get(dKey) ?? 0) + 1);
      dislikeState.set(dKey, Boolean(on));

      const basePrefix = cacheKey(`title:${profileId}:${titleId}`);
      const allTitlePrefix = cacheKey(`title:${profileId}:`);
      if (on) {
        const prevHome = readCache(`home:${profileId}`);
        const prevSaved = readCache(`saved:${profileId}`);
        const prevPick = readCache(`pick:${profileId}`);
        const titleSnaps = [];
        if (allTitlePrefix) {
          for (const [k, raw] of [...mem]) {
            if (!raw || !k.startsWith(allTitlePrefix)) continue;
            const isTarget = k === basePrefix || k.startsWith(`${basePrefix}:`);
            const hasInSimilar = Array.isArray(raw.similar) && raw.similar.includes(titleId);
            if (!isTarget && !hasInSimilar) continue;
            const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
            titleSnaps.push([suffix, JSON.parse(JSON.stringify(raw))]);
            const copy = { ...raw };
            if (isTarget) copy.is_disliked = true;
            if (hasInSimilar) copy.similar = raw.similar.filter((id) => id !== titleId);
            writeTitleCache(suffix, copy);
          }
        }
        snapshots.set(snapKey, {
          home: prevHome ? JSON.parse(JSON.stringify(prevHome)) : null,
          saved: prevSaved ? JSON.parse(JSON.stringify(prevSaved)) : null,
          pick: prevPick ? JSON.parse(JSON.stringify(prevPick)) : null,
          titles: titleSnaps,
        });
        const drop = new Set([titleId]);
        if (prevHome) writeCache(`home:${profileId}`, stripDislikedFromRaw(prevHome, drop));
        if (prevSaved) writeCache(`saved:${profileId}`, stripDislikedFromRaw(prevSaved, drop));
        if (prevPick) writeCache(`pick:${profileId}`, stripDislikedFromRaw(prevPick, drop));
      } else {
        const snap = snapshots.get(snapKey);
        if (snap) {
          if (snap.home) writeCache(`home:${profileId}`, snap.home);
          if (snap.saved) writeCache(`saved:${profileId}`, snap.saved);
          if (snap.pick) writeCache(`pick:${profileId}`, snap.pick);
          for (const [suffix, raw] of snap.titles ?? []) writeTitleCache(suffix, raw);
          snapshots.delete(snapKey);
        }
        if (basePrefix) {
          for (const [k, raw] of [...mem]) {
            if ((k === basePrefix || k.startsWith(`${basePrefix}:`)) && raw) {
              const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
              writeTitleCache(suffix, { ...raw, is_disliked: false });
            }
          }
        }
      }
      const known = knownTitles.get(titleId);
      if (known) known.isDisliked = Boolean(on);
    },

    rollbackDislike(profileId, titleId, prevOn) {
      const dKey = `${profileId}:${titleId}`;
      const snapKey = `dislike:${profileId}:${titleId}`;
      dislikeEpoch.set(dKey, (dislikeEpoch.get(dKey) ?? 0) + 1);
      dislikeState.set(dKey, Boolean(prevOn));
      const snap = snapshots.get(snapKey);
      if (snap) {
        if (snap.home) writeCache(`home:${profileId}`, snap.home);
        if (snap.saved) writeCache(`saved:${profileId}`, snap.saved);
        if (snap.pick) writeCache(`pick:${profileId}`, snap.pick);
        for (const [suffix, raw] of snap.titles ?? []) writeTitleCache(suffix, raw);
        snapshots.delete(snapKey);
      } else {
        const basePrefix = cacheKey(`title:${profileId}:${titleId}`);
        if (basePrefix) {
          for (const [k, raw] of [...mem]) {
            if ((k === basePrefix || k.startsWith(`${basePrefix}:`)) && raw) {
              const suffix = k.slice(`${CACHE_PREFIX}${household}:`.length);
              writeTitleCache(suffix, { ...raw, is_disliked: Boolean(prevOn) });
            }
          }
        }
      }
      const known = knownTitles.get(titleId);
      if (known) known.isDisliked = Boolean(prevOn);
    },

    async setDislike(profileId, titleId, on) {
      const dKey = `${profileId}:${titleId}`;
      pendingDislike.set(dKey, (pendingDislike.get(dKey) ?? 0) + 1);
      let res;
      try {
        res = await request(`/api/dislike/${encodeURIComponent(titleId)}?profile=${encodeURIComponent(profileId)}`, {
          method: 'PUT',
          body: { on: Boolean(on) },
          quiet: true,
        });
      } finally {
        const left = (pendingDislike.get(dKey) ?? 1) - 1;
        if (left > 0) pendingDislike.set(dKey, left);
        else pendingDislike.delete(dKey);
        dislikeEpoch.set(dKey, (dislikeEpoch.get(dKey) ?? 0) + 1);
      }
      if (res.status === 404 || res.status === 405 || res.status === 501) {
        capabilities.dislike = false;
        return { ok: false, unsupported: true };
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      dropCache(`history:${profileId}`);
      return { ok: true, id: res.data?.id ?? titleId, isDisliked: Boolean(res.data?.is_disliked ?? on) };
    },

    cachedHistory(profileId) {
      const raw = readCache(`history:${profileId}`);
      return raw ? normalizeHistory(raw, images, knownTitles) : null;
    },

    async history(profileId, { from = null } = {}) {
      const params = new URLSearchParams({ profile: profileId });
      if (from) params.set('from', String(from));
      const res = await request(`/api/history?${params}`);
      if (res.status === 404 || res.status === 405 || res.status === 501) {
        capabilities.history = false;
        return { ok: false, unsupported: true };
      }
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      if (!from) writeCache(`history:${profileId}`, res.data);
      return { ok: true, data: normalizeHistory(res.data, images, knownTitles) };
    },

    async sendShown(profileId, payload, { keepalive = false } = {}) {
      if (!capabilities.shown || !token || !profileId || !payload?.shown?.length) return { ok: true };
      const res = await request(`/api/shown?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: payload,
        keepalive,
        quiet: true,
        ignoreUnauthorized: true,
      });
      if (res.status === 404 || res.status === 405 || res.status === 501) {
        capabilities.shown = false;
        return { ok: false, unsupported: true };
      }
      return { ok: Boolean(res.ok) };
    },

    async why(profileId) {
      const res = await request(`/api/why?profile=${encodeURIComponent(profileId)}`);
      if (res.status === 404 || res.status === 405 || res.status === 501) {
        return { ok: false, unsupported: true };
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      return { ok: true, data: res.data };
    },

    // Drops a title that the updated service no longer knows (404 unknown_title) and triggers quiet page refresh.
    dropStaleTitle(profileId, titleId) {
      knownTitles.delete(titleId);
      const basePrefix = cacheKey(`title:${profileId}:${titleId}`);
      if (basePrefix) {
        for (const k of [...mem.keys()]) {
          if (k === basePrefix || k.startsWith(`${basePrefix}:`)) {
            mem.delete(k);
            removeStorage(k);
          }
        }
      }
      for (const suffix of [`home:${profileId}`, `saved:${profileId}`, `pick:${profileId}`]) {
        const raw = readCache(suffix);
        if (!raw) continue;
        let touched = false;
        if (raw.titles && Object.prototype.hasOwnProperty.call(raw.titles, titleId)) {
          const titles = { ...raw.titles };
          delete titles[titleId];
          raw.titles = titles;
          touched = true;
        }
        if (Array.isArray(raw.rows)) {
          raw.rows = raw.rows.map((r) => (Array.isArray(r.titles) ? { ...r, titles: r.titles.filter((id) => id !== titleId) } : r))
            .filter((r) => !Array.isArray(r.titles) || r.titles.length > 0);
          touched = true;
        }
        if (Array.isArray(raw.featured)) raw.featured = raw.featured.filter((id) => id !== titleId);
        if (Array.isArray(raw.picks)) raw.picks = raw.picks.filter((id) => id !== titleId);
        if (touched) writeCache(suffix, raw);
      }
    },

    // Live TV endpoints ------------------------------------------------------

    cachedLive(profileId, { country = null } = {}) {
      const full = readCache(`live:${profileId}`);
      if (full) return normalizeLive(full, images, knownChannels, homeCountry);
      if (country) {
        const sub = readCache(`live:${profileId}:${String(country).toLowerCase()}`);
        if (sub) return normalizeLive(sub, images, knownChannels, String(country).toLowerCase());
      }
      return null;
    },

    async live(profileId, { country = null, kind = null, q = null } = {}, { signal } = {}) {
      const params = new URLSearchParams({ profile: profileId });
      if (country) params.set('country', String(country).toUpperCase());
      if (kind) params.set('kind', kind === 'documentaries' ? 'documentary' : kind);
      if (q) params.set('q', String(q).slice(0, 100));
      const res = await request(`/api/live?${params}`, { signal, quiet: Boolean(q) });
      if (res.aborted) return { ok: false, aborted: true };
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      const raw = res.data;
      if (raw && Array.isArray(raw.saved)) {
        const prefix = `${profileId}:`;
        let saved = [...raw.saved];
        for (const [k, on] of pendingChannelSave) {
          if (!k.startsWith(prefix)) continue;
          const cid = k.slice(prefix.length);
          saved = saved.filter((id) => id !== cid);
          if (on) saved.unshift(cid);
        }
        raw.saved = saved;
      }
      if (!q && !kind) {
        if (!country) writeCache(`live:${profileId}`, raw);
        else writeCache(`live:${profileId}:${String(country).toLowerCase()}`, raw);
      }
      return { ok: true, data: normalizeLive(raw, images, knownChannels, homeCountry) };
    },

    // One part of a line of channels: a list (a country, "mine") with a kind, from a place, around a channel or around a number.
    async liveLine(profileId, { list, kind = 'all', count = 60, from = null, at = null, number = null }, { quiet = false, signal } = {}) {
      const params = new URLSearchParams({ profile: profileId, list: list === 'mine' ? list : String(list).toUpperCase(), kind: SERVICE_KIND[kind] ?? kind, count });
      if (number !== null) params.set('number', number);
      else if (at !== null) params.set('at', at);
      else params.set('from', from ?? 0);
      const res = await request(`/api/live?${params}`, { signal, quiet });
      if (res.aborted) return { ok: false, aborted: true };
      if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away), unauthorized: Boolean(res.unauthorized) };
      const raw = res.data;
      noteClock(raw?.clock);
      const prefix = `${profileId}:`;
      const pending = [...pendingChannelSave].filter(([k]) => k.startsWith(prefix));
      if (pending.length && raw) {
        if (Array.isArray(raw.saved)) {
          let saved = [...raw.saved];
          for (const [k, on] of pending) {
            const cid = k.slice(prefix.length);
            saved = saved.filter((id) => id !== cid);
            if (on) saved.unshift(cid);
          }
          raw.saved = saved;
        }
        if (Array.isArray(raw.channels)) {
          const map = new Map(pending.map(([k, on]) => [k.slice(prefix.length), Boolean(on)]));
          raw.channels = raw.channels.map((c) => (c && map.has(String(c.id)) ? { ...c, is_saved: map.get(String(c.id)) } : c));
        }
      }
      const data = normalizeLine(raw, images, knownChannels);
      for (const [k, on] of pending) {
        const c = knownChannels.get(k.slice(prefix.length));
        if (c) c.isSaved = Boolean(on);
      }
      if (data.from === 0 && data.channels.length) writeCache(`live-line:${profileId}`, raw);
      return { ok: true, data };
    },

    // Only the beginning of the line that was opened last is kept on the device.
    cachedLiveLine(profileId, list, kind) {
      const raw = readCache(`live-line:${profileId}`);
      if (!raw) return null;
      const data = normalizeLine(raw, images, knownChannels);
      return data.list === list && data.kind === kind ? data : null;
    },

    homeCountry: () => homeCountry,
    livePicture(channelId, size, stamp) {
      const url = pictureUrl(images, 'live', `${channelId}-${size}.jpg`);
      return url ? `${url}?t=${stamp}` : null;
    },

    optimisticSaveChannel(profileId, channelId, on) {
      const snapKey = `liveSave:${profileId}:${channelId}`;
      const patch = (raw) => {
        const saved = Array.isArray(raw.saved) ? raw.saved.filter((id) => id !== channelId) : [];
        if (on) saved.unshift(channelId);
        const channels = Array.isArray(raw.channels)
          ? raw.channels.map((c) => (c.id === channelId ? { ...c, is_saved: Boolean(on) } : c))
          : raw.channels;
        return { ...raw, saved, channels };
      };
      const prev = readCache(`live:${profileId}`);
      const prevLine = readCache(`live-line:${profileId}`);
      const ch = knownChannels.get(channelId);
      snapshots.set(snapKey, {
        live: prev ? JSON.parse(JSON.stringify(prev)) : null,
        line: prevLine ? JSON.parse(JSON.stringify(prevLine)) : null,
        hadSaved: ch ? ch.isSaved : !on,
      });
      if (prev) writeCache(`live:${profileId}`, patch(prev));
      if (prevLine) writeCache(`live-line:${profileId}`, patch(prevLine));
      if (ch) ch.isSaved = Boolean(on);
    },

    rollbackSaveChannel(profileId, channelId) {
      const snapKey = `liveSave:${profileId}:${channelId}`;
      const snap = snapshots.get(snapKey);
      snapshots.delete(snapKey);
      if (snap?.live) writeCache(`live:${profileId}`, snap.live);
      if (snap?.line) writeCache(`live-line:${profileId}`, snap.line);
      const ch = knownChannels.get(channelId);
      if (ch && snap) ch.isSaved = Boolean(snap.hadSaved);
    },

    async saveChannel(profileId, channelId, on) {
      const key = `${profileId}:${channelId}`;
      pendingChannelSave.set(key, Boolean(on));
      const method = on ? 'PUT' : 'DELETE';
      let res;
      try {
        res = await request(`/api/live/${encodeURIComponent(channelId)}/saved?profile=${encodeURIComponent(profileId)}`, { method });
      } finally {
        pendingChannelSave.delete(key);
      }
      if (!res.ok) return { ok: false, away: Boolean(res.away), unauthorized: Boolean(res.unauthorized), error: res.error };
      snapshots.delete(`liveSave:${profileId}:${channelId}`);
      return { ok: true, isSaved: Boolean(res.data?.is_saved ?? on) };
    },

    // `tried`: the lines that gave nothing since the channel was opened, oldest first. The service then names one that was
    // not tried yet. `isEmpty`: the last of them had no picture at all, so it goes behind the others for a while.
    async livePlay(profileId, channelId, { source: sourceIndex = 0, tried = [], isEmpty = false } = {}) {
      const res = await request(`/api/live/${encodeURIComponent(channelId)}/play?profile=${encodeURIComponent(profileId)}`, {
        method: 'POST',
        body: {
          source: Math.max(0, Number(sourceIndex) || 0),
          ...(tried.length ? { tried, is_empty: isEmpty } : {}),
        },
      });
      if (!res.ok) {
        return {
          ok: false,
          notFound: res.status === 404,
          away: Boolean(res.away),
          unauthorized: Boolean(res.unauthorized),
          error: res.error,
        };
      }
      return {
        ok: true,
        data: {
          id: res.data?.id ?? channelId,
          name: res.data?.name ?? '',
          stream: res.data?.stream ?? null,
          source: Number.isInteger(res.data?.source) ? res.data.source : sourceIndex,
          sources: Number.isInteger(res.data?.sources) && res.data.sources > 0 ? res.data.sources : 1,
          way: Number.isInteger(res.data?.way) ? res.data.way : null, // null: a service that only knows sources
        },
      };
    },

    // Counts a channel in "Your channels" after 60s of moving picture; any refusal is ignored without a word.
    async liveWatched(profileId, channelId) {
      if (!profileId || !channelId) return { ok: false };
      const res = await request(`/api/live/${encodeURIComponent(channelId)}/watched?profile=${encodeURIComponent(profileId)}`, {
        method: 'PUT',
        quiet: true,
      });
      return { ok: Boolean(res.ok) };
    },
  };
  if (token && readPendingStops().length) {
    Promise.resolve().then(() => { if (active === self) flushPendingStops(); });
  }
  return self;
}

let active = createServiceSource();

export const getSource = () => active;
export function useSource(next) {
  if (next?.isDemo && stopListenersCleanup) {
    stopListenersCleanup();
    stopListenersCleanup = null;
  }
  active = next;
  return active;
}
export function resetServiceSource() { active = createServiceSource(); return active; }

// Live facade delegating to the currently active source (real service or ?demo=1 sample).
export const source = new Proxy({}, {
  get(_, prop) {
    const val = active[prop];
    return typeof val === 'function' ? val.bind(active) : val;
  },
});
