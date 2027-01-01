// Formatting of lengths, ratings, quiet lines and play targets, plus demo-catalogue helpers via source. No DOM in here.
import { aheadMs } from './clock.js';
import { spoken, tr } from './language.js';
import { countryLabel, genreName, genreShort, source, wordKind, wordLabel } from './source.js';
import { store } from './store.js';

export { genreName, wordKind, wordLabel };
export const LETTERS_MIN = 2;
export const SEARCH_POLL_MS = [400, 800, 1600, 2500];

const QUIET_MAX = 60; // characters
const VOTES_MIN = 1000;

export const title = (id) => source.title(id);
export const titles = (ids) => ids.map(title).filter(Boolean);
export const profile = (id) => store.person(id)?.profile ?? source.profile?.(id);

// Demo catalogue helpers (used by ?demo=1 and unit tests via the demo source).
export const featured = (profileId) => source.demo?.featured(profileId) ?? [];
export const firstRows = (p, progress) => source.demo?.firstRows(p, progress) ?? [];
export const deeperRows = (p, progress) => source.demo?.deeperRows(p, progress) ?? [];
export const popularRow = () => source.demo?.popularRow() ?? { id: 'popular', name: tr('row.popular'), items: [] };
export const savedRow = (saved, progress) => source.demo?.savedRow(saved, progress) ?? null;
export const picks = (p, progress) => source.demo?.picks(p, progress) ?? [];
export const genreTiles = () => source.demo?.genreTiles() ?? [];
export const inGenre = (genre) => source.demo?.inGenre(genre) ?? [];
export const search = (text) => source.demo?.search(text) ?? [];
export const find = (opts) => source.demo?.find(opts) ?? null;

// What was typed, once there is enough of it to look for.
export const lookFor = (query) => (query.trim().length >= LETTERS_MIN ? query.trim() : '');

export function searchCacheKey({ q = '', word = null, genre = null } = {}) {
  if (word) return `word:${typeof word === 'object' ? word.id : word}`;
  if (genre) return `genre:${genre}`;
  if (q) return `q:${q}`;
  return 'browse';
}

// Merges a later answer to the same search question behind what is already shown: no card moves.
export function mergeSearchRows(prevRows, nextRows, { maxRows = 2 } = {}) {
  const prev = Array.isArray(prevRows) ? prevRows : [];
  const next = Array.isArray(nextRows) ? nextRows.filter((r) => r?.items?.length) : [];
  if (!prev.length) return next.slice(0, maxRows).map((r) => ({ ...r, items: [...r.items] }));
  if (!next.length) return prev.map((r) => ({ ...r, items: [...r.items] }));
  const used = new Set();
  const out = prev.map((row) => {
    let idx = next.findIndex((r, i) => !used.has(i) && r.id === row.id);
    if (idx < 0 && prev.length === 1 && next.length === 1 && row.key && row.key === next[0].key) idx = 0;
    const items = [...row.items];
    if (idx >= 0) {
      used.add(idx);
      const seen = new Set(items.map((t) => t.id));
      for (const t of next[idx].items) {
        if (!seen.has(t.id)) { seen.add(t.id); items.push(t); }
      }
    }
    return { ...row, items };
  });
  for (let i = 0; i < next.length && out.length < maxRows; i++) {
    if (!used.has(i)) out.push({ ...next[i], items: [...next[i].items] });
  }
  return out;
}

export function mergeSearchWords(prevWords, nextWords, { max = 6 } = {}) {
  const prev = Array.isArray(prevWords) ? prevWords : [];
  const next = Array.isArray(nextWords) ? nextWords : [];
  if (!prev.length) return next.slice(0, max);
  const seen = new Set(prev.map((w) => w.id));
  const out = [...prev];
  for (const w of next) {
    if (out.length >= max) break;
    if (!seen.has(w.id)) { seen.add(w.id); out.push(w); }
  }
  return out;
}

export function mergeSearchChannels(prevChannels, nextChannels) {
  const prev = Array.isArray(prevChannels) ? prevChannels : [];
  const next = Array.isArray(nextChannels) ? nextChannels : [];
  if (!prev.length) return [...next];
  const seen = new Set(prev.map((c) => c.id));
  const out = [...prev];
  for (const c of next) {
    if (!seen.has(c.id)) { seen.add(c.id); out.push(c); }
  }
  return out;
}

export function duration(minutes) {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return tr(h && m ? 'length.both' : h ? 'length.hours' : 'length.minutes', { h, m });
}

export const minutesLeft = (minutes) => {
  const left = Math.max(1, Math.round(minutes));
  return left < 60 ? tr('left.minutes', { m: left }) : tr('left.length', { length: duration(left) });
};

// IMDb's score as a number out of 5, like '4.3'. Null when too few people voted to trust it.
export const ratingOf = (t) => {
  if (!t) return null;
  if (t.score !== undefined) return t.score;
  return t.imdb?.votes >= VOTES_MIN ? (Math.round(Math.round(t.imdb.score * 10) / 2) / 10).toFixed(1) : null;
};

export const episode = (t, s, e) => t?.seasons?.find((x) => x.n === s)?.episodes?.find((x) => x.n === e);

// In minutes, or null when TMDB does not know.
export const runtimeOf = (t, p) => (t?.kind === 'movie' ? t.runtime : episode(t, p?.s, p?.e)?.runtime ?? t?.runtime) || null;

function timeLeft(t, p) {
  if (Number.isFinite(p?.minutesLeft)) return minutesLeft(p.minutesLeft);
  const total = runtimeOf(t, p);
  if (!total) return null;
  return minutesLeft(total * (1 - p.at));
}

// 'S2 E3'
export const placeOf = ({ s, e }) => tr('episode.at', { s, e });

export function leftLabel(t, p) {
  if (p?.isNew) return tr('episodes.new');
  return [t.kind === 'series' && p?.s && placeOf(p), timeLeft(t, p)].filter(Boolean).join(', ');
}

export function toDate(value) {
  if (value == null || value === '') return null;
  if (value instanceof Date) return Number.isFinite(value.getTime()) ? value : null;
  if (typeof value === 'number') {
    const ms = value < 1e12 ? value * 1000 : value;
    const d = new Date(ms);
    return Number.isFinite(d.getTime()) ? d : null;
  }
  const s = String(value).trim();
  if (/^\d{4}-\d{2}-\d{2}$/.test(s)) {
    const [y, m, day] = s.split('-').map(Number);
    const d = new Date(y, m - 1, day);
    return Number.isFinite(d.getTime()) ? d : null;
  }
  const d = new Date(s);
  return Number.isFinite(d.getTime()) ? d : null;
}

export function formatDayMonth(value, { includeYear = 'auto' } = {}) {
  const d = toDate(value);
  if (!d) return '';
  const sameYear = d.getFullYear() === new Date().getFullYear();
  const withYear = includeYear === true || (includeYear === 'auto' && !sameYear);
  try {
    if (typeof Intl !== 'undefined' && Intl.DateTimeFormat) {
      const opts = withYear ? { day: 'numeric', month: 'long', year: 'numeric' } : { day: 'numeric', month: 'long' };
      return new Intl.DateTimeFormat(spoken(), opts).format(d);
    }
  } catch { /* fallback below */ }
  return withYear ? `${d.getDate()}-${d.getMonth() + 1}-${d.getFullYear()}` : `${d.getDate()}-${d.getMonth() + 1}`;
}

export function formatMonthHeading(value) {
  const d = toDate(value);
  if (!d) return '';
  const sameYear = d.getFullYear() === new Date().getFullYear();
  try {
    if (typeof Intl !== 'undefined' && Intl.DateTimeFormat) {
      const opts = sameYear ? { month: 'long' } : { month: 'long', year: 'numeric' };
      const text = new Intl.DateTimeFormat(spoken(), opts).format(d);
      return text ? text[0].toUpperCase() + text.slice(1) : text;
    }
  } catch { /* fallback below */ }
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}`;
}

// Translates one length part from the service (`length: [{ key, minutes?, count? }]`).
function lengthPart(part) {
  if (!part || !part.key) return null;
  switch (part.key) {
    case 'duration': return part.minutes ? duration(part.minutes) : null;
    case 'time_left': return part.minutes ? minutesLeft(part.minutes) : null;
    case 'per_episode': return part.minutes ? tr('each', { length: duration(part.minutes) }) : null;
    case 'seasons': return part.count ? tr('seasons', { n: part.count }) : null;
    case 'episodes': return part.count ? tr('episodes', { n: part.count }) : null;
    case 'episodes_left': return part.count ? tr('episodes.left', { n: part.count }) : null;
    case 'last_episode': return tr('episodes.last');
    default: return null;
  }
}

// The info line. From the service, parts come as keys in `t.length`.
// In the sample, compute from runtime and seasons.
export function costLine(t, p) {
  const hasNew = Boolean(p?.isNew || t.place?.isNew);
  const withNew = (parts) => {
    if (!hasNew) return parts;
    const label = tr('episodes.new');
    return parts.includes(label) ? parts : [...parts, label];
  };
  if (Array.isArray(t.length)) return withNew(t.length.map(lengthPart).filter(Boolean));
  if (t.kind === 'movie') return [p ? timeLeft(t, p) : t.runtime && duration(t.runtime)].filter(Boolean);
  if (!t.seasons?.length) return withNew([]);
  if (!p) {
    const first = t.seasons[0].episodes;
    const count = t.seasons.length;
    return withNew([
      first?.[0]?.runtime && tr('each', { length: duration(first[0].runtime) }),
      count > 1 ? tr('seasons', { n: count }) : first ? tr('episodes', { n: first.length }) : null,
    ].filter(Boolean));
  }
  // The episode that Continue plays is one of the episodes left.
  const season = t.seasons.find((s) => s.n === p.s)?.episodes;
  if (!season?.length) return withNew([]);
  const left = season.length - season.findIndex((e) => e.n === p.e);
  const total = runtimeOf(t, p);
  return withNew([total && duration(total), left > 1 ? tr('episodes.left', { n: left }) : tr('episodes.last')].filter(Boolean));
}

// What kind of film or series it is, in at most three words.
export const genreLine = (t) => (t.genres ?? []).slice(0, 3).map(genreShort).join(', ');

// How popular a title is right now, when the service names a chart we understand.
export function chartLabel(t) {
  const c = t?.chart;
  if (!c || typeof c !== 'object') return '';
  if (c.list === 'netflix' && c.country && Number.isInteger(c.rank) && c.rank > 0) {
    return tr('chart.netflix', { rank: c.rank, country: countryLabel(c.country) });
  }
  if (c.list === 'week') return tr('chart.week');
  return '';
}

// Popularity (when any), year, at most three genres, and as many names as fit on one line.
export function quietLine(t) {
  const years = t.year ? (t.lastYear ? `${t.year}–${t.lastYear}` : t.year) : null;
  const start = [chartLabel(t), years, genreLine(t)].filter(Boolean).join(' · ');
  let names = (t.cast ?? []).slice(0, 3);
  while (names.length && `${start}${start ? ' · ' : ''}${names.join(', ')}`.length > QUIET_MAX) names = names.slice(0, -1);
  if (!names.length) return start;
  return start ? `${start} · ${names.join(', ')}` : names.join(', ');
}

// The episode this person is going to watch next: their saved place, else what the service says in title.play.
export function nextEpisodePlace(t, progress) {
  if (t?.kind !== 'series') return null;
  if (progress?.s > 0 && progress?.e > 0) return { s: progress.s, e: progress.e };
  const s = t.play?.season;
  const e = t.play?.episode;
  return s > 0 && e > 0 ? { s, e } : null;
}

// The main button is where a film and a series differ. Same button, other words.
export function playTarget(t, p) {
  if (t.kind === 'movie') return { label: tr(p ? 'play.resume' : 'play.movie'), note: null, s: null, e: null };
  const s = p?.s ?? t.play?.season ?? t.seasons?.[0]?.n ?? 1;
  const e = p?.e ?? t.play?.episode ?? t.seasons?.[0]?.episodes?.[0]?.n ?? 1;
  const note = p?.episodeName ?? episode(t, s, e)?.name ?? null;
  return { label: tr(p ? 'play.continue' : 'play.episode', { at: placeOf({ s, e }) }), note, s, e };
}

// Where Play leads: the given episode, or else the one the viewer is at.
export function playRoute(t, p, s, e) {
  const target = playTarget(t, p);
  return { name: 'play', id: t.id, s: s ?? target.s, e: e ?? target.e };
}

// What a search for a playable version is about.
export const playKey = ({ id, s, e }) => (s ? `${id}/${s}/${e}` : id);

// The episode after this one, also across seasons. Null for a movie and after the last one.
export const nextEpisode = (route) => episodeBy(route, 1);
export const previousEpisode = (route) => episodeBy(route, -1);
function episodeBy({ id, s, e }, step) {
  const all = (title(id)?.seasons ?? []).flatMap((x) => (x.episodes ?? []).map((y) => ({ name: 'play', id, s: x.n, e: y.n })));
  return all[all.findIndex((x) => x.s === s && x.e === e) + step] ?? null;
}

// The second at which an episode is over: where its credits start when that is known, or else its very end.
export const overAt = (id, total) => Math.max(0, total - (source.demo?.credits(id) || 0));

function clockFromMs(ms) {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

export function nowNext(channel, date = new Date()) {
  if (!channel) return null;
  // Real service channel with absolute start_at / end_at timestamps: follows the clock automatically.
  if (channel.fromService) {
    const t = date.getTime() + aheadMs();
    const cur = channel.now;
    const nxt = channel.next;
    if (cur && cur.name && Number.isFinite(cur.startAt) && Number.isFinite(cur.endAt) && cur.endAt > cur.startAt && t < cur.endAt) {
      const done = Math.max(0, Math.min(1, (t - cur.startAt) / (cur.endAt - cur.startAt)));
      return {
        now: cur.name,
        episode: cur.episode ?? null,
        synopsis: cur.synopsis ?? null,
        picture: cur.picture ?? null,
        from: clockFromMs(cur.startAt),
        until: clockFromMs(cur.endAt),
        done,
        next: nxt?.name ?? null,
        nextEpisode: nxt?.episode ?? null,
        nextFrom: Number.isFinite(nxt?.startAt) ? clockFromMs(nxt.startAt) : null,
      };
    }
    if (nxt && nxt.name && Number.isFinite(nxt.startAt) && Number.isFinite(nxt.endAt) && nxt.endAt > nxt.startAt && t >= nxt.startAt && t < nxt.endAt) {
      const done = Math.max(0, Math.min(1, (t - nxt.startAt) / (nxt.endAt - nxt.startAt)));
      return {
        now: nxt.name,
        episode: nxt.episode ?? null,
        synopsis: null,
        picture: nxt.picture ?? null,
        from: clockFromMs(nxt.startAt),
        until: clockFromMs(nxt.endAt),
        done,
        next: null,
        nextEpisode: null,
        nextFrom: null,
      };
    }
    return null;
  }
  if (!channel.shows?.length) return null;
  const minutes = date.getHours() * 60 + date.getMinutes();
  const cycle = channel.shows.reduce((sum, [, len]) => sum + len, 0);
  let start = Math.floor(minutes / cycle) * cycle;
  let i = 0;
  while (start + channel.shows[i][1] <= minutes) start += channel.shows[i++][1];
  const [name, length, picture] = channel.shows[i];
  const clock = (m) => `${String(Math.floor(m / 60) % 24).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;
  return {
    now: name,
    episode: null,
    picture: picture ?? channel.picture ?? null,
    from: clock(start),
    until: clock(start + length),
    done: (minutes - start) / length,
    next: channel.shows[(i + 1) % channel.shows.length][0],
    nextEpisode: null,
    nextFrom: clock(start + length),
  };
}
