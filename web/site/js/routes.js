// Reads and checks a route. Only known screens and known titles get through. No DOM in here.
import { episode, title } from './library.js';
import { channelById } from './live.js';
import { LINE_KINDS } from './live-data.js';
import { source } from './source.js';

const SIMPLE = ['home', 'search', 'pick', 'saved', 'history', 'settings', 'face', 'about'];
const MOVED = new Map([['me', 'settings']]); // what the avatar page held, for older links and sessions
const BAD_IDS = new Set(['constructor', '__proto__', 'prototype', 'toString', 'valueOf']);
const SAFE_ID = /^[a-z0-9][a-z0-9_-]{0,119}$/i;
const LIST = /^(mine|[a-z]{2})$/;

const validTitleId = (id) => {
  if (typeof id !== 'string' || !SAFE_ID.test(id) || BAD_IDS.has(id)) return false;
  return source.isDemo ? Boolean(title(id)) : true;
};

const safeFrom = (from) => {
  if (!from || typeof from !== 'object' || typeof from.row !== 'string' || !SAFE_ID.test(from.row)) return null;
  const at = Number.isInteger(from.at) && from.at >= 0 ? from.at : 0;
  return { row: from.row, at };
};

// A list of channels with one kind of them, or null when it is not one.
const safeLine = (list, kind) => {
  const name = String(list ?? '').toLowerCase();
  return LIST.test(name) ? { list: name, kind: LINE_KINDS.includes(kind) ? kind : 'all' } : null;
};

export function check(route) {
  if (!route || typeof route !== 'object') return null;
  const { name, id, channel } = route;
  if (MOVED.has(name)) return { name: MOVED.get(name) };
  if (SIMPLE.includes(name)) return { name };
  if (name === 'why') {
    const focusId = typeof id === 'string' && SAFE_ID.test(id) && !BAD_IDS.has(id) ? id : null;
    return focusId ? { name: 'why', id: focusId } : { name: 'why' };
  }
  if (name === 'live') {
    if (!source.can('liveTv')) return null;
    const wanted = route.list ?? id;
    if (!wanted) return { name: 'live' };
    const line = safeLine(wanted, route.kind);
    return line ? { name: 'live', ...line } : null;
  }
  if (name === 'title' && validTitleId(id)) return route.at === 'episodes' ? { name, id, at: 'episodes' } : { name, id };
  if (name !== 'play') return null;
  if (channel) {
    if (!source.can('liveTv')) return null;
    const line = route.line ? safeLine(route.line.list, route.line.kind) : null;
    if (typeof channel !== 'string' || !SAFE_ID.test(channel) || BAD_IDS.has(channel)) return null;
    const known = source.isDemo ? channelById(channel)?.id : channel;
    if (!known) return null;
    return line ? { name, channel: known, line } : { name, channel: known };
  }
  if (!source.can('play')) return null;
  const from = safeFrom(route.from);
  const attach = (r) => (from ? { ...r, from } : r);
  if (!source.isDemo) {
    if (!validTitleId(id)) return null;
    if (route.s == null || route.s === '') return attach({ name, id, s: null, e: null });
    const s = Number(route.s);
    const e = Number(route.e);
    return Number.isInteger(s) && s > 0 && Number.isInteger(e) && e > 0 ? attach({ name, id, s, e }) : null;
  }
  const t = title(id);
  if (!t) return null;
  if (t.kind === 'movie') return attach({ name, id, s: null, e: null });
  const s = Number(route.s);
  const e = Number(route.e);
  return episode(t, s, e) ? attach({ name, id, s, e }) : null;
}

// #/title/movie-603, #/play/series-1399/2/3, #/channel/ch-0123456789abcdef, #/live/be, #/live/be/sport, #/search
export function parse(hash) {
  const [name, id, s, e] = hash.replace(/^#\/?/, '').split('/');
  if (name === 'channel') return check({ name: 'play', channel: id });
  if (name === 'live') return check({ name: 'live', list: id || null, kind: s });
  return check({ name, id, s, e });
}
