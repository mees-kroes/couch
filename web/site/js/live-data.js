// Live TV as lines of channels: one list (a country, or "mine") with one kind. A line can have thousands of places,
// so it only holds the parts somebody looked at; the service sends the rest when it is needed. No DOM in here.
import { ALL_LIVE_KINDS, allChannels, yourChannels } from './live.js';
import { tr } from './language.js';
import { nowNext } from './library.js';
import { countryLabel, source } from './source.js';
import { store } from './store.js';

export const MINE = 'mine';
export const REST = 'zz';
export const ALL = 'all';
// Only under their own chip, never in a whole list.
export const APART = ['radio', 'events', 'nonstop'];
export const LINE_KINDS = [ALL, ...ALL_LIVE_KINDS, ...APART];

const PART = 60; // places asked for at once
const AT_ONCE = 2; // questions on their way at the same time
const WAIT_KEEP = 3; // older waiting parts kept behind the newest look
const LINES_KEPT = 6;
const REACH = 30; // channels kept ready on both sides of the one that is on
const LOCAL_MS = 60000;

export const listName = (list) => (list === MINE ? tr('live.yours') : list === REST ? tr('live.kind.other') : countryLabel(list));
export const kindLabel = (kind) => tr(`live.kind.${kind}`);

// One line, shared by the page with the tiles, the player and its list of channels.
export class LiveLine {
  constructor(profileId, list, kind = ALL) {
    this.profileId = profileId;
    this.list = list;
    this.kind = kind;
    this.lists = []; // [{ list, channels }], for the first row of chips
    this.kinds = []; // [{ kind, channels }], for the second one
    this.total = null; // null: nothing known yet
    this.readAt = null;
    this.version = 0; // rises whenever the list changes and older parts are thrown away
    this.isOld = false;
    this.cards = new Map(); // place -> channel
    this.waiting = []; // questions that still have to go out
    this.asking = new Set(); // parts on their way right now
    this.locating = null; // at=<id> lookup waiting or on its way
    this.busy = 0;
    this.listeners = new Set();
  }

  // The channel there, or null while it is still on its way.
  at(index) { return this.cards.get(index) ?? null; }

  // -1 when it is not in one of the parts that are here.
  indexOf(id) {
    for (const [index, c] of this.cards) if (c.id === id) return index;
    return -1;
  }

  on(fn) {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  tell() { for (const fn of [...this.listeners]) fn(this); }

  // What was kept on this device of the beginning, so that there is something at once.
  takeKept() {
    if (this.total !== null) return true;
    const kept = source.cachedLiveLine?.(this.profileId, this.list, this.kind);
    if (!kept) return false;
    this.take(kept);
    return true;
  }

  // The first part: from a place, around a channel or around a number. Says where that one stands.
  async open({ from = 0, at = null, number = null } = {}) {
    const res = await ask(this, number !== null ? { number } : at !== null ? { at } : { from: partOf(from) });
    if (!res.ok) return { ok: false, notReady: Boolean(res.notReady), away: Boolean(res.away) };
    const { found } = res.data;
    if (this.take(res.data)) this.tell();
    return { ok: true, index: at === null && number === null ? Math.min(from, Math.max(0, this.total - 1)) : found?.index ?? -1 };
  }

  // Takes over one answer. An older answer is dropped only when it disagrees about the list;
  // a list that changed throws away what stood at other places before.
  take(data) {
    const nextList = data.list || this.list;
    const nextKind = data.kind || this.kind;
    const isOther = this.total !== null && (this.list !== nextList || this.kind !== nextKind || this.total !== data.total
      || data.channels.some((c, i) => this.cards.has(data.from + i) && this.cards.get(data.from + i).id !== c.id));
    const isOlder = Number.isFinite(data.readAt) && Number.isFinite(this.readAt) && data.readAt < this.readAt;
    if (isOlder && isOther) return false;
    if (isOlder) {
      data.channels.forEach((c, i) => {
        if (!this.cards.has(data.from + i)) this.cards.set(data.from + i, c);
      });
      return true;
    }
    const prevList = this.list;
    const prevKind = this.kind;
    if (isOther) {
      this.cards.clear();
      this.version += 1;
    }
    this.list = nextList;
    this.kind = nextKind;
    this.lists = data.lists;
    this.kinds = data.kinds;
    this.total = data.total;
    this.isOld = Boolean(data.isOld);
    if (Number.isFinite(data.readAt)) this.readAt = data.readAt;
    data.channels.forEach((c, i) => this.cards.set(data.from + i, c));
    if (prevList !== this.list || prevKind !== this.kind) rekeyLine(this, prevList, prevKind);
    return true;
  }

  hasPart(part) {
    if (this.total === null) return false;
    const end = Math.min(this.total, part + PART);
    if (end <= part) return true;
    for (let i = part; i < end; i++) if (!this.cards.has(i)) return false;
    return true;
  }

  // Sees to it that these places come: the newest look goes first, and only the last three older waiting parts stay.
  need(from, to) {
    if (this.total === null) return;
    const end = Math.min(this.total, to);
    const fresh = [];
    for (let i = Math.max(0, from); i < end; i++) {
      if (this.cards.has(i)) continue;
      const part = partOf(i);
      if (!this.asking.has(part)) fresh.push(part);
      i = part + PART - 1;
    }
    if (fresh.length) {
      const older = this.waiting.filter((part) => !fresh.includes(part));
      this.waiting = [...fresh, ...older.slice(0, WAIT_KEEP)];
    }
    this.pump();
  }

  // Finds where a channel stands after the list changed, sharing the same two-at-once limit as need().
  locate(id) {
    if (!id) return Promise.resolve({ ok: false, index: -1 });
    return new Promise((resolve) => {
      if (this.locating?.id === id) {
        this.locating.waiters.push(resolve);
        return;
      }
      if (this.locating) {
        for (const fn of this.locating.waiters) fn({ ok: false, index: -1 });
      }
      this.locating = { id, waiters: [resolve], inFlight: false };
      this.pump();
    });
  }

  // Everything a press on next or previous can lead to.
  around(index, reach = REACH) {
    if (this.total === null) return;
    this.need(index - reach, index + reach + 1);
    if (index - reach < 0) this.need(this.total + index - reach, this.total);
    if (index + reach >= this.total) this.need(0, index + reach + 1 - this.total);
  }

  pump() {
    if (this.busy < AT_ONCE && this.locating && !this.locating.inFlight) {
      const job = this.locating;
      job.inFlight = true;
      this.busy += 1;
      ask(this, { at: job.id }, { quiet: true }).then((res) => {
        this.busy -= 1;
        if (this.locating === job) this.locating = null;
        let index = -1;
        if (res.ok) {
          const accepted = this.take(res.data);
          index = res.data.found?.index ?? -1;
          if (accepted) this.tell();
        }
        for (const fn of job.waiters) fn({ ok: res.ok, index });
        this.pump();
      });
    }
    while (this.busy < AT_ONCE && this.waiting.length) {
      const part = this.waiting.shift();
      if (this.asking.has(part) || (this.total !== null && part >= this.total) || this.hasPart(part)) continue;
      this.asking.add(part);
      this.busy += 1;
      ask(this, { from: part }, { quiet: true }).then((res) => {
        this.busy -= 1;
        this.asking.delete(part);
        if (res.ok && this.take(res.data)) this.tell();
        this.pump();
      });
    }
  }

  // What is on moves on: asks for these places again, whoever stands there now stays until the answer is there.
  async renew(from, to) {
    if (this.total === null) return false;
    const first = partOf(Math.max(0, from));
    const last = partOf(Math.max(0, Math.min(this.total, to) - 1));
    const parts = [];
    for (let part = first; part <= last; part += PART) parts.push(part);
    const answers = await Promise.all(parts.map((part) => ask(this, { from: part }, { quiet: true })));
    const good = answers.filter((res) => res.ok);
    let changed = false;
    for (const res of good) if (this.take(res.data)) changed = true;
    if (changed) this.tell();
    return good.length > 0;
  }

  // Next or previous, round at both ends.
  step(index, delta) {
    return this.total ? (((index + delta) % this.total) + this.total) % this.total : index;
  }

  // The channel with this number in this list: { line, index, channel }, or null when nobody has it. In "mine" it is
  // looked up in the list of the country of the channel that is on.
  async byNumber(number, { country = null } = {}) {
    for (const [index, c] of this.cards) {
      if (c.number === number && this.list !== MINE) return { line: this, index, channel: c };
    }
    const whole = lineOf(this.list === MINE ? (country || homeList()) : this.list, ALL, this.profileId);
    const res = await ask(whole, { number }, { quiet: true });
    const found = res.ok ? res.data.found : null;
    if (!found) return null;
    // Numbers of the radio have a line of their own.
    const line = res.data.kind === ALL ? whole : lineOf(res.data.list, res.data.kind, this.profileId);
    line.take(res.data);
    line.tell();
    const channel = line.at(found.index);
    return channel ? { line, index: found.index, channel } : null;
  }
}

const partOf = (index) => Math.floor(Math.max(0, index) / PART) * PART;
const lineKey = (profileId, list, kind) => `${profileId}|${list}|${kind}`;

// Lines that were used last stay: from the tiles to the player and back costs no question.
const lines = new Map();
export function lineOf(list, kind = ALL, profileId = store.profileId) {
  const name = String(list || homeList()).toLowerCase();
  const key = lineKey(profileId, name, kind);
  const held = lines.get(key) ?? new LiveLine(profileId, name, kind);
  lines.delete(key);
  lines.set(key, held);
  while (lines.size > LINES_KEPT) lines.delete(lines.keys().next().value);
  return held;
}

// Moves a line to the list/kind the service actually answered with, so an empty "mine" is never kept under its old key.
function rekeyLine(line, prevList, prevKind) {
  const oldKey = lineKey(line.profileId, prevList, prevKind);
  const newKey = lineKey(line.profileId, line.list, line.kind);
  if (lines.get(oldKey) === line) {
    lines.delete(oldKey);
    lines.delete(newKey);
    lines.set(newKey, line);
    while (lines.size > LINES_KEPT) lines.delete(lines.keys().next().value);
  }
  if (prevList === MINE && line.list !== MINE) {
    try {
      if (localStorage.getItem(keptKey(line.profileId)) === MINE) localStorage.removeItem(keptKey(line.profileId));
    } catch { /* ignore */ }
  }
}

export function clearRememberedLists() {
  try {
    if (typeof localStorage === 'undefined' || typeof localStorage.length !== 'number' || !localStorage.key) return;
    const drop = [];
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k && k.startsWith(KEPT_PREFIX)) drop.push(k);
    }
    for (const k of drop) localStorage.removeItem(k);
  } catch { /* ignore */ }
}

export function forgetLines({ clearStorage = false } = {}) {
  lines.clear();
  local = null;
  without.clear();
  on = null;
  onFor = null;
  if (clearStorage) clearRememberedLists();
}

// A channel was saved or taken away: "mine" is another line now, and the first row of chips can be another one.
export function forgetMine(profileId = store.profileId) {
  for (const key of [...lines.keys()]) if (key.startsWith(`${profileId}|${MINE}|`)) lines.delete(key);
  local = null;
}

// Where somebody without a line of his own begins: the list he had last, else the one of his own country.
export const homeList = () => source.homeCountry?.() ?? source.demo?.country ?? 'nl';
const KEPT_PREFIX = 'couch-live-list:';
const keptKey = (profileId) => `${KEPT_PREFIX}${profileId}`;
export function lastList(profileId = store.profileId) {
  try {
    const kept = localStorage.getItem(keptKey(profileId));
    if (kept && /^(mine|[a-z]{2})$/.test(kept)) return kept;
  } catch { /* nothing kept */ }
  return homeList();
}
export function rememberList(list, profileId = store.profileId) {
  try { localStorage.setItem(keptKey(profileId), list); } catch { /* private mode or full */ }
}

// The line a channel belongs in when somebody comes from elsewhere (search, a kept address).
export function lineOfChannel(c) {
  return lineOf(c?.country || homeList(), APART.includes(c?.kind) ? c.kind : ALL);
}

// The channel that was on last: the page with the tiles comes back on it, for the one who was watching.
let on = null;
let onFor = null;
export const noteOn = (line, index, c) => {
  on = { list: line.list, kind: line.kind, index, id: c.id };
  onFor = store.profileId;
};
export function takeOn() {
  const was = onFor === store.profileId ? on : null;
  on = null;
  return was;
}

// Asking ---------------------------------------------------------------------

async function ask(line, where, { quiet = false } = {}) {
  const { profileId, list, kind } = line;
  if (source.can('lists')) return source.liveLine(profileId, { list, kind, count: PART, ...where }, { quiet });
  const all = await localChannels(profileId);
  return all.ok ? { ok: true, data: localAnswer(all, { list, kind, count: PART, ...where }) } : all;
}

// A service of before (and ?demo=1) hands over everything at once: the same lines, made here.
let local = null;
async function localChannels(profileId) {
  if (source.isDemo) {
    return { ok: true, channels: allChannels(), saved: store.me.savedChannels, watched: store.me.watchedChannels, home: homeList() };
  }
  if (local && local.profileId === profileId && Date.now() - local.at < LOCAL_MS) return local;
  const res = await source.live(profileId);
  if (!res.ok) return res;
  store.syncLiveChannels(profileId, res.data);
  local = {
    ok: true, profileId, at: Date.now(), channels: res.data.channels, saved: res.data.saved, watched: res.data.mostWatched, home: res.data.defaultCountry, isOld: res.data.isOld,
  };
  return local;
}

export function localAnswer({ channels, saved, watched, home, isOld = false }, { list, kind, count, from = null, at = null, number = null }) {
  const byList = new Map();
  const byId = new Map();
  for (const c of channels) {
    const name = c.country || REST;
    if (!byList.has(name)) byList.set(name, []);
    const own = byList.get(name);
    const copy = c.number ? { ...c } : { ...c, number: own.length + 1 };
    own.push(copy);
    byId.set(copy.id, copy);
  }
  const mine = yourChannels(saved, watched, (id) => byId.get(id) ?? null);
  const names = [...byList.keys()].filter((name) => name !== home && name !== REST).sort((a, b) => byList.get(b).length - byList.get(a).length);
  const lists = [
    ...(mine.length ? [{ list: MINE, channels: mine.length }] : []),
    ...[home, ...names, REST].filter((name) => byList.has(name)).map((name) => ({ list: name, channels: byList.get(name).length })),
  ];
  const chosen = lists.some((l) => l.list === list) ? list : (byList.has(home) ? home : lists[0]?.list ?? home);
  const own = chosen === MINE ? mine : byList.get(chosen) ?? [];
  const kinds = chosen === MINE ? [] : [
    { kind: ALL, channels: own.length },
    ...ALL_LIVE_KINDS.map((name) => ({ kind: name, channels: own.filter((c) => c.kind === name).length })).filter((k) => k.channels),
  ];
  const wanted = number !== null || !kinds.some((k) => k.kind === kind) ? ALL : kind;
  const line = wanted === ALL ? own : own.filter((c) => c.kind === wanted);
  const index = at !== null ? line.findIndex((c) => c.id === at) : number !== null ? line.findIndex((c) => c.number === number) : -1;
  const begin = index >= 0 ? Math.max(0, index - Math.floor(count / 2)) : Math.max(0, from ?? 0);
  return {
    readAt: Date.now(),
    isOld,
    list: chosen,
    kind: wanted,
    lists,
    kinds,
    total: line.length,
    from: begin,
    found: index >= 0 ? { id: line[index].id, index } : null,
    channels: line.slice(begin, begin + count),
  };
}

// Pictures -------------------------------------------------------------------

const without = new Map(); // channels whose picture did not come, and until when nobody asks again
const LATE_MS = 5000; // the first time it may only have been late
const WITHOUT_MS = 60000;

// The address of what is on that channel now. The same address within `everyMs`, so that nothing is fetched twice.
export function livePicture(c, size = 's', everyMs = 30000) {
  if (!c || (without.get(c.id) ?? 0) > Date.now()) return null;
  if (!source.can('lists')) return nowNext(c)?.picture ?? null;
  if (!c.hasPicture) return null;
  return source.livePicture(c.id, size, Math.floor(Date.now() / everyMs));
}
export function notePictureGone(c) {
  if (!c) return;
  const now = Date.now();
  const isAgain = without.has(c.id) && now - without.get(c.id) < WITHOUT_MS;
  without.set(c.id, now + (isAgain ? WITHOUT_MS : LATE_MS));
}
// The line was gone and is back: what did not come then says nothing about now.
export function forgetPicturesGone() { without.clear(); }
