// Live TV channel cleaning, deduplication, grouping and search. No DOM in here.
import { tr } from './language.js';
import { nowNext } from './library.js';
import { countryLabel, source } from './source.js';

const defaultCountry = () => source.demo?.country ?? 'nl';
const rawChannels = () => source.demo?.channels() ?? [];

export const LIVE_KINDS = ['general', 'sport', 'movies', 'kids', 'news', 'documentaries', 'music', 'regional'];
export const ALL_LIVE_KINDS = [...LIVE_KINDS, 'other'];

const KIND_MATCH = [
  ['general', /^(general|entertainment|algemeen|basis|national|tv|main)$/],
  ['sport', /^sports?$/],
  ['movies', /^(films?\s*(?:&|and|en)\s*series|movies?\s*(?:&|and|en)\s*series|films?|movies?|cinema|series)$/],
  ['kids', /^(kids|children|jeugd|kinderen|family)$/],
  ['news', /^(news|nieuws)$/],
  ['documentaries', /^(documentar(?:y|ies)|docu|knowledge|wetenschap|nature)$/],
  ['music', /^(music|muziek)$/],
  ['regional', /^(regional|regionaal|local|lokaal)$/],
];

const TAGS = /\b(?:UHD|FHD|HD|SD|4K|8K|HEVC|H\.?265|H\.?264|RAW|VIP|BACKUP|LOW|50FPS|60FPS)(?:\s*[/+&-]\s*(?:UHD|FHD|HD|SD|4K|8K|HEVC|H\.?265|H\.?264|RAW|VIP|BACKUP|LOW|50FPS|60FPS))*\b/gi;
const COUNTRY_PREFIX = /^\s*([A-Za-z]{2})\s*[|:/-]\s*(.*)$/;
const plain = (s) => String(s ?? '').normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

// Turns raw provider group names like "NL| SPORT HD/4K" into { country, kind, clean }.
export function parseGroup(raw, fallbackCountry = defaultCountry()) {
  const text = String(raw ?? '').trim();
  const match = text.match(COUNTRY_PREFIX);
  const country = match ? match[1].toLowerCase() : fallbackCountry;
  const rest = match ? match[2] : text;
  const stripped = rest
    .replace(/\([^)]*\)|\[[^\]]*\]/g, ' ')
    .replace(TAGS, ' ')
    .replace(/[|:/]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  const lower = stripped.toLowerCase();
  const found = KIND_MATCH.find(([, re]) => re.test(lower));
  const kind = found ? found[0] : 'general';
  const clean = stripped ? stripped[0].toUpperCase() + stripped.slice(1).toLowerCase() : '';
  return { country, kind, clean };
}

// Strips leading country tags and trailing quality/feed tags so duplicate entries share one key.
export function cleanChannelName(name) {
  const text = String(name ?? '').trim();
  const match = text.match(COUNTRY_PREFIX);
  const base = match ? match[2] : text;
  return base
    .replace(/\([^)]*\)|\[[^\]]*\]/g, ' ')
    .replace(TAGS, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

// Keeps each channel once, preferring an entry that has a guide over one that does not.
export function dedupeChannels(list) {
  const byKey = new Map();
  const order = [];
  for (const raw of list) {
    const { country, kind } = parseGroup(raw.group);
    const channel = { ...raw, country, kind };
    const key = `${country}:${plain(cleanChannelName(raw.name))}`;
    if (!byKey.has(key)) {
      byKey.set(key, channel);
      order.push(key);
    } else {
      const prev = byKey.get(key);
      if (!prev.shows?.length && channel.shows?.length) byKey.set(key, channel);
    }
  }
  return order.map((key) => byKey.get(key));
}

let cachedFor = null;
let cached = null;
let aliases = null;
function ensureCache() {
  const list = rawChannels();
  if (cached && cachedFor === list) return;
  cachedFor = list;
  cached = dedupeChannels(list);
  const byKey = new Map(cached.map((c) => [`${c.country}:${plain(cleanChannelName(c.name))}`, c]));
  aliases = new Map();
  for (const raw of list) {
    const { country } = parseGroup(raw.group);
    const key = `${country}:${plain(cleanChannelName(raw.name))}`;
    if (byKey.has(key)) aliases.set(raw.id, byKey.get(key));
  }
}

export function allChannels() {
  ensureCache();
  return cached;
}

export function channelById(id) {
  if (!id) return null;
  if (!source.isDemo) return source.channel?.(id) ?? null;
  ensureCache();
  return aliases.get(id) ?? null;
}

// Saved channels first, then most watched, each once. Empty when the person has neither.
export function yourChannels(savedIds = [], watchedMap = new Map(), lookup = channelById) {
  const watched = Array.isArray(watchedMap)
    ? watchedMap
    : [...watchedMap].filter(([, count]) => count > 0).sort((a, b) => b[1] - a[1]).map(([id]) => id);
  const seen = new Set();
  const list = [];
  for (const id of [...savedIds, ...watched]) {
    const c = lookup(id);
    if (!c || seen.has(c.id)) continue;
    seen.add(c.id);
    list.push(c);
  }
  return list;
}

// Finds channels by name, programme on now, kind or country.
// Whether a channel's own name begins with what somebody typed, in whole words: "beacon", "beacon 1", "beacon1".
function beginsWith(c, typed) {
  let run = '';
  for (const word of plain(c.name).split(/[^\p{L}\p{N}]+/u)) {
    run += word;
    if (run.length >= typed.length) break;
  }
  return run === typed;
}

// Who types the name of a channel wants that channel: those stand above the films, all others below them.
// A match or a channel that shows one series all day carries the name of a club or a film, so it stays below.
export function splitChannels(channels, text) {
  const typed = plain(text).replace(/[^\p{L}\p{N}]+/gu, '');
  const named = typed.length < 2 ? [] : channels.filter((c) => c.kind !== 'nonstop' && c.kind !== 'events' && beginsWith(c, typed));
  return { named, others: channels.filter((c) => !named.includes(c)) };
}

export function searchChannels(text, date = new Date()) {
  const q = plain(text).trim();
  if (!q) return [];
  const rank = (c) => {
    const name = plain(c.name);
    if (name.startsWith(q)) return 0;
    if (name.includes(` ${q}`)) return 1;
    if (name.includes(q)) return 2;
    const p = nowNext(c, date);
    if (p && plain(p.now).includes(q)) return 3;
    if (plain(tr(`live.kind.${c.kind}`)).startsWith(q) || plain(c.kind).startsWith(q) || plain(countryLabel(c.country)).startsWith(q)) return 4;
    return 9;
  };
  return allChannels().map((c) => [rank(c), c]).filter(([r]) => r < 9).sort((a, b) => a[0] - b[0]).map(([, c]) => c);
}
