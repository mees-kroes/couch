// Per-person remembered places on this device, and the retry queue for lost stop reports.
// Never stores film names or auth tokens.

const PLACES_KEY = 'couch-places';
const STOPS_KEY = 'couch-stops';
export const LOCAL_PLACE_FRESH_MS = 10 * 60 * 1000;
export const LOCAL_PLACE_MAX = 20;
export const STOP_MAX_AGE_MS = 6 * 60 * 60 * 1000;
export const STOP_MAX_COUNT = 5;

let stopSeq = 0;
const lastSent = new Map();

function readJson(key) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

function writeJson(key, value) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* private mode or full quota */ }
}

function removeKey(key) {
  try { localStorage.removeItem?.(key); } catch { /* ignore */ }
}

const episodeMatch = (a, b) => a.id === b.id && (a.s ?? null) === (b.s ?? null) && (a.e ?? null) === (b.e ?? null);

// Local remembered places (per person, at most 20 entries, never names) ------

function readAllPlaces() {
  const raw = readJson(PLACES_KEY);
  return raw && typeof raw === 'object' && !Array.isArray(raw) ? raw : {};
}

export function saveLocalPlace(profileId, { id, s = null, e = null, at, total = 0 }, now = Date.now()) {
  if (!profileId || !id || !Number.isFinite(at) || at < 0) return;
  const all = readAllPlaces();
  const prev = Array.isArray(all[profileId]) ? all[profileId] : [];
  const target = { id: String(id), s: s ?? null, e: e ?? null };
  const entry = {
    id: target.id,
    ...(target.s != null ? { s: Number(target.s), e: Number(target.e) } : {}),
    at: Math.round(at * 10) / 10,
    ...(Number.isFinite(total) && total > 0 ? { total: Math.round(total) } : {}),
    t: now,
  };
  const next = [entry, ...prev.filter((x) => x && typeof x === 'object' && !episodeMatch(x, target))].slice(0, LOCAL_PLACE_MAX);
  all[profileId] = next;
  writeJson(PLACES_KEY, all);
}

// Where this device last was in this film, however long ago: { at, total (0 when it was not known), t }.
export function lastLocalPlace(profileId, { id, s = null, e = null }) {
  if (!profileId || !id) return null;
  const all = readAllPlaces();
  const list = Array.isArray(all[profileId]) ? all[profileId] : [];
  const target = { id: String(id), s: s ?? null, e: e ?? null };
  const found = list.find((x) => x && typeof x === 'object' && episodeMatch(x, target));
  if (!found || !Number.isFinite(found.at) || !Number.isFinite(found.t)) return null;
  return { at: found.at, total: Number.isFinite(found.total) && found.total > 0 ? found.total : 0, t: found.t };
}

export function recentLocalPlace(profileId, film, now = Date.now()) {
  const last = lastLocalPlace(profileId, film);
  return last && now - last.t < LOCAL_PLACE_FRESH_MS ? last : null;
}

// Whether this device knows more of a title than the service can: watched here just now, or a stop that did not get through yet.
export function isAheadOfService(profileId, id, now = Date.now()) {
  if (!profileId || !id) return false;
  const list = readAllPlaces()[profileId];
  const isRecent = Array.isArray(list) && list.some((x) => x && typeof x === 'object' && x.id === id && now - x.t < LOCAL_PLACE_FRESH_MS);
  return isRecent || readPendingStops(now).some((x) => x.key.startsWith(`${profileId}:${id}:`));
}

export function clearLocalPlaces() {
  removeKey(PLACES_KEY);
}

// Pending stop reports (at most 5 waiting, at most 6 hours old, oldest first) -

export function stopFilmKey(profileId, { titleId = null, s = null, e = null } = {}, playId = '') {
  if (titleId) return `${profileId}:${titleId}:${s ?? ''}:${e ?? ''}`;
  return `${profileId}:play:${playId}`;
}

function cleanStops(raw, now = Date.now()) {
  if (!Array.isArray(raw)) return [];
  const fresh = raw
    .filter((x) => x && typeof x === 'object' && typeof x.profileId === 'string' && typeof x.playId === 'string'
      && typeof x.key === 'string' && x.body && typeof x.body === 'object'
      && Number.isFinite(x.t) && now - x.t <= STOP_MAX_AGE_MS
      && x.t > (lastSent.get(x.key) ?? 0))
    .sort((a, b) => a.t - b.t);
  // Keep only the newest entry per film/episode, then cap to the 5 most recent (ordered oldest first).
  const byKey = new Map();
  for (const item of fresh) byKey.set(item.key, item);
  return [...byKey.values()].sort((a, b) => a.t - b.t).slice(-STOP_MAX_COUNT);
}

export function readPendingStops(now = Date.now()) {
  const raw = readJson(STOPS_KEY);
  const cleaned = cleanStops(raw, now);
  if (Array.isArray(raw) && cleaned.length !== raw.length) {
    if (cleaned.length) writeJson(STOPS_KEY, cleaned);
    else removeKey(STOPS_KEY);
  }
  return cleaned;
}

function writeStops(list) {
  if (list.length) writeJson(STOPS_KEY, list);
  else removeKey(STOPS_KEY);
}

export function queuePendingStop({ profileId, playId, key, body }, now = Date.now()) {
  const id = `${now}-${++stopSeq}`;
  const entry = { id, profileId, playId, key, body, t: now };
  const list = cleanStops([...readPendingStops(now), entry], now);
  writeStops(list);
  return entry;
}

export function dropPendingStop(id, now = Date.now()) {
  const prev = readPendingStops(now);
  const next = prev.filter((x) => x.id !== id);
  if (next.length !== prev.length) writeStops(next);
}

export function noteReportSent(key, at = Date.now()) {
  if (!key) return;
  const prev = lastSent.get(key) ?? 0;
  if (at > prev) lastSent.set(key, at);
  const list = readPendingStops(at);
  const next = list.filter((x) => !(x.key === key && x.t <= at));
  if (next.length !== list.length) writeStops(next);
}

export function isReportStale(key, at) {
  return Boolean(key && at <= (lastSent.get(key) ?? 0));
}

export function clearPendingStops() {
  lastSent.clear();
  removeKey(STOPS_KEY);
}

export function resetSentMarks() {
  lastSent.clear();
}
