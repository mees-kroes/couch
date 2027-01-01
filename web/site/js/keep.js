// Keeps films and episodes on the phone (Android app 0.6+ with canKeep and service capability 'keep'),
// plays them locally with or without internet, manages the offline "On your phone" view, and syncs offline places.
import { artOf } from './art.js';
import { openAsk } from './ask.js';
import {
  appCanKeep, appKeep, appKeepNow, appKeepRemove, appKeepStop, appKept, appOnline,
  deviceAbilities, onKeptEvent, onOnlineEvent, safePlayUrl,
} from './bridge.js';
import { el, icon, showNotice } from './dom.js';
import { decimal, deviceLanguage, lastLanguage, tr } from './language.js';
import { placeOf, toDate } from './library.js';
import { OFF, normLang, subtitleList, tongueName } from './options.js';
import { HOME } from './session.js';
import { apiUrl, baseUrl, isKeptPath, source } from './source.js';
import { store } from './store.js';

const OFFLINE_PLACES_KEY = 'couch-keep-places';
const MAX_OFFLINE_PLACES = 50;
const MAX_PLACE_AGE_MS = 60 * 24 * 60 * 60 * 1000;
const KEEP_POLL_MS = 750;
const ADDRESS_COOLDOWN_MS = 60 * 1000;
const ADDRESS_AGAIN_MS = 5 * 60 * 1000; // nothing to be had right now: asked again this much later
const ADDRESS_SAME_MAX = 2; // after this many new addresses for one file broke within a minute, ask for another file
const FIRST_ANSWER_MS = 5000; // how long the first questions get before showing what is on the phone
const KNOCKS_MS = [0, 3000, 15 * 1000]; // how long until Couch is asked again whether it can be reached
const KNOCK_WAIT_MS = 8000; // and how long each time it gets to answer
const RING_R = 9;
const RING_C = 2 * Math.PI * RING_R;
const SVG_NS = 'http://www.w3.org/2000/svg';
const ACTIVE_STATES = new Set(['waiting', 'wifi', 'coming', 'done', 'address', 'full']);

let appRef = null;
let onOfflineVisual = null;
let onBackOnlineRefresh = null;
let getSavedProfileId = null;
const items = new Map(); // key -> app entry
const pending = new Map(); // key -> { cancelled, playId, timer }
const lastAddressAt = new Map(); // key -> timestamp ms
const addressSameFile = new Map(); // key -> { file, givenAt, quickBreaks }
const addressInFlight = new Set(); // key
const addressAgain = new Map(); // key -> timer: there was nothing to be had, and it is asked again later
const mounted = new Set(); // { key, btn, note }
const listeners = new Set(); // fn(key)
const flushingProfiles = new Map(); // profileId -> Promise
let unsubs = [];
let offline = false;
let isShown = false; // the page of what is on the phone stands there instead of the ordinary one
let onlineKnown = true;
let knockTimer = null;
let firstAnswerTimer = null;
let pendingOnlineReturn = false;
let enteredOfflineFrom = false;
let startupAddressChecked = false;
let lastDoneSign = '';
let pruneQueued = false;

export function keepKey(id, s = null, e = null) {
  return s != null && e != null ? `${id}:${Number(s)}:${Number(e)}` : String(id);
}

export function parseKeepKey(key) {
  const parts = String(key ?? '').split(':');
  if (parts.length >= 3) {
    const s = Number(parts[1]);
    const e = Number(parts[2]);
    if (Number.isInteger(s) && s > 0 && Number.isInteger(e) && e > 0) {
      return { id: parts[0], s, e };
    }
  }
  return { id: parts[0] || '', s: null, e: null };
}

export function isUnreleased(item, now = Date.now()) {
  if (!item) return false;
  if (item.isOut === false) return true;
  if (!item.outOn) return false;
  const d = toDate(item.outOn);
  return Boolean(d && d.getTime() > now);
}

function fullUrl(address) {
  if (!address || typeof address !== 'string') return null;
  const trimmed = address.trim();
  if (!trimmed) return null;
  try {
    const base = baseUrl() || globalThis.location?.href;
    const href = base ? new URL(trimmed, base).href : trimmed;
    return safePlayUrl(href);
  } catch {
    return null;
  }
}

function baseName(url) {
  if (!url || typeof url !== 'string') return null;
  const clean = url.split(/[?#]/, 1)[0];
  const i = clean.lastIndexOf('/');
  return i >= 0 ? (clean.slice(i + 1) || null) : (clean || null);
}

function isPhoneApp() {
  return Boolean(appRef && appRef.view === 'phone' && !appRef.isDemo && appCanKeep());
}

function hasAnyDone() {
  for (const entry of items.values()) {
    if (entry?.state === 'done') return true;
  }
  return false;
}

// Without anything on the phone there is nothing to show instead: then everything is as it was before.
function canOffline() {
  return isPhoneApp() && hasAnyDone();
}

function enabled() {
  if (!isPhoneApp()) return false;
  if (source.can('keep')) return true;
  return offline && canOffline();
}

function canKeepDownload() {
  return isPhoneApp() && !offline && source.can('keep') && source.isConnected();
}

// Offline places storage (newest per movie/episode, at most 50, max 60 days old, never future) ---

function readAllOfflinePlaces() {
  try {
    const raw = JSON.parse(localStorage.getItem(OFFLINE_PLACES_KEY));
    return raw && typeof raw === 'object' && !Array.isArray(raw) ? raw : {};
  } catch {
    return {};
  }
}

function writeAllOfflinePlaces(all) {
  try {
    const keys = Object.keys(all).filter((k) => Array.isArray(all[k]) && all[k].length > 0);
    if (!keys.length) {
      localStorage.removeItem?.(OFFLINE_PLACES_KEY);
      return;
    }
    const next = {};
    for (const k of keys) next[k] = all[k];
    localStorage.setItem(OFFLINE_PLACES_KEY, JSON.stringify(next));
  } catch { /* private mode or full quota */ }
}

function cleanPlaceList(list, now = Date.now()) {
  if (!Array.isArray(list)) return [];
  const byKey = new Map();
  for (const item of list) {
    if (!item || typeof item !== 'object' || typeof item.id !== 'string' || !item.id) continue;
    const atMs = Number(item.at_ms);
    const posMs = Number(item.position_ms);
    if (!Number.isFinite(atMs) || atMs > now || now - atMs > MAX_PLACE_AGE_MS) continue;
    if (!Number.isFinite(posMs) || posMs < 0) continue;
    const s = item.season != null ? Number(item.season) : null;
    const e = item.episode != null ? Number(item.episode) : null;
    if ((s != null || e != null) && !(Number.isInteger(s) && s > 0 && Number.isInteger(e) && e > 0)) continue;
    const k = keepKey(item.id, s, e);
    const prev = byKey.get(k);
    if (!prev || atMs >= prev.at_ms) {
      const durMs = Number(item.duration_ms);
      byKey.set(k, {
        id: item.id,
        ...(s != null ? { season: s, episode: e } : {}),
        position_ms: Math.max(0, Math.round(posMs)),
        ...(Number.isFinite(durMs) && durMs > 0 ? { duration_ms: Math.round(durMs) } : {}),
        at_ms: Math.round(atMs),
      });
    }
  }
  return [...byKey.values()].sort((a, b) => b.at_ms - a.at_ms).slice(0, MAX_OFFLINE_PLACES);
}

function saveOfflinePlace(profileId, { id, s = null, e = null, positionMs, durationMs = 0, atMs = Date.now() }) {
  if (!profileId || !id || !Number.isFinite(positionMs) || positionMs < 0) return;
  const now = Math.max(Date.now(), atMs);
  const clampedAt = Math.min(now, atMs);
  const all = readAllOfflinePlaces();
  const prev = Array.isArray(all[profileId]) ? all[profileId] : [];
  const entry = {
    id: String(id),
    ...(s != null && e != null ? { season: Number(s), episode: Number(e) } : {}),
    position_ms: Math.max(0, Math.round(positionMs)),
    ...(Number.isFinite(durationMs) && durationMs > 0 ? { duration_ms: Math.round(durationMs) } : {}),
    at_ms: Math.round(clampedAt),
  };
  all[profileId] = cleanPlaceList([...prev, entry], now);
  writeAllOfflinePlaces(all);

  // Reflect progress locally right away.
  if (store.profileId === profileId && durationMs > 0) {
    const ratio = Math.max(0, Math.min(1, positionMs / durationMs));
    if (ratio >= 0.9) {
      if (s != null && e != null) {
        store.setEpisodeWatched(id, s, e, true);
        const cur = store.progress(id);
        if (!cur || (cur.s === Number(s) && cur.e === Number(e))) store.removeProgress(id);
      } else {
        store.setTitleWatched(id, true);
        store.removeProgress(id);
      }
    } else if (positionMs >= 5000) {
      store.setProgress(id, {
        ...(s != null && e != null ? { s: Number(s), e: Number(e) } : {}),
        at: ratio,
      });
    }
  }
}

function forgetOfflinePlace(profileId, { id, s = null, e = null }, atMs) {
  if (!profileId || !id || !Number.isFinite(atMs)) return;
  const key = keepKey(id, s, e);
  const all = readAllOfflinePlaces();
  const prev = Array.isArray(all[profileId]) ? all[profileId] : null;
  if (!prev?.length) return;
  const next = prev.filter((p) => keepKey(p.id, p.season ?? null, p.episode ?? null) !== key || p.at_ms > atMs);
  if (next.length !== prev.length) {
    all[profileId] = next;
    writeAllOfflinePlaces(all);
  }
}

function hydrateOfflinePlaces(profileId) {
  if (!profileId || store.profileId !== profileId) return;
  const list = readOfflinePlaces(profileId);
  for (const p of [...list].reverse()) {
    const s = p.season ?? null;
    const e = p.episode ?? null;
    const entry = items.get(keepKey(p.id, s, e));
    const fallbackDurMs = (entry?.length_ms > 0 ? entry.length_ms : 0)
      || (entry?.info?.expectedSeconds || (entry?.info?.episodeRuntime || entry?.info?.runtime || 0) * 60) * 1000;
    const durMs = p.duration_ms || fallbackDurMs || 0;
    if (durMs <= 0) continue;
    const ratio = Math.max(0, Math.min(1, p.position_ms / durMs));
    if (ratio >= 0.9) {
      if (s != null && e != null) {
        store.setEpisodeWatched(p.id, s, e, true);
        const cur = store.progress(p.id);
        if (!cur || (cur.s === s && cur.e === e)) store.removeProgress(p.id);
      } else {
        store.setTitleWatched(p.id, true);
        store.removeProgress(p.id);
      }
    } else if (p.position_ms >= 5000) {
      store.setProgress(p.id, {
        ...(s != null && e != null ? { s, e } : {}),
        at: ratio,
      });
    }
  }
}

function readOfflinePlaces(profileId = null, now = Date.now()) {
  const all = readAllOfflinePlaces();
  if (profileId) return cleanPlaceList(all[profileId], now);
  const out = {};
  for (const [pid, list] of Object.entries(all)) {
    const cleaned = cleanPlaceList(list, now);
    if (cleaned.length) out[pid] = cleaned;
  }
  return out;
}

function offlinePlace(profileId, { id, s = null, e = null }) {
  if (!profileId || !id) return null;
  const key = keepKey(id, s, e);
  const list = readOfflinePlaces(profileId);
  const found = list.find((p) => keepKey(p.id, p.season ?? null, p.episode ?? null) === key);
  if (!found) return null;
  return {
    at: found.position_ms / 1000,
    total: found.duration_ms ? found.duration_ms / 1000 : 0,
    t: found.at_ms,
  };
}

// Something of this title was watched without internet, and the service has not heard it yet.
const hasUnsentPlace = (profileId, id) => readOfflinePlaces(profileId).some((p) => p.id === id);

async function flushOfflinePlaces() {
  if (!source.isConnected() || !onlineKnown || source.isAway()) return;
  if (!source.can('keep')) return;
  const now = Date.now();
  const byProfile = readOfflinePlaces(null, now);
  const profileIds = new Set([...Object.keys(byProfile), ...flushingProfiles.keys()]);
  for (const profileId of profileIds) {
    if (flushingProfiles.has(profileId)) {
      await flushingProfiles.get(profileId);
      continue;
    }
    const batch = byProfile[profileId];
    if (!batch?.length) continue;
    const job = (async () => {
      const res = await source.sendPlaces(profileId, batch);
      if (!res.ok) return;
      // Forget only after a confirmed answer, and never drop a newer place written while in flight.
      const sentAt = new Map(batch.map((p) => [keepKey(p.id, p.season ?? null, p.episode ?? null), p.at_ms]));
      const all = readAllOfflinePlaces();
      const latest = cleanPlaceList(all[profileId], Date.now());
      all[profileId] = latest.filter((p) => {
        const k = keepKey(p.id, p.season ?? null, p.episode ?? null);
        return !sentAt.has(k) || p.at_ms > sentAt.get(k);
      });
      writeAllOfflinePlaces(all);
    })();
    flushingProfiles.set(profileId, job);
    try {
      await job;
    } finally { // not .finally(): the browser of an older phone does not know that one
      if (flushingProfiles.get(profileId) === job) flushingProfiles.delete(profileId);
    }
  }
}

// Payload construction for CouchAndroid.keep(json) ---------------------------

function rawPartsOf(parts) {
  if (!Array.isArray(parts)) return [];
  return parts
    .filter((p) => p && (Number.isFinite(p.start_ms) || Number.isFinite(p.start)))
    .map((p) => (Number.isFinite(p.start_ms)
      ? { kind: p.kind === 'ad' ? 'ads' : p.kind, start_ms: Math.round(p.start_ms), end_ms: Math.round(p.end_ms) }
      : { kind: p.kind === 'ad' ? 'ads' : p.kind, start_ms: Math.round(p.start * 1000), end_ms: Math.round(p.end * 1000) }));
}

function selectKeepWords(titleId, subtitles, profileId = null) {
  if (!Array.isArray(subtitles) || !subtitles.length) return [];
  const opts = (profileId && store.person(profileId)?.options) || store.me.options;
  const wanted = [];
  const picked = opts.picks?.[titleId]?.subtitles;
  if (picked && picked !== OFF) wanted.push(normLang(picked) || picked);
  for (const code of subtitleList(opts)) {
    const norm = normLang(code) || code;
    if (norm && !wanted.includes(norm)) wanted.push(norm);
  }
  if (!wanted.length) return [];

  const pools = wanted.map((lang) => {
    const entry = subtitles.find((s) => normLang(s.language) === lang);
    if (!entry?.tracks?.length) return [];
    return entry.tracks
      .filter((t) => t && t.origin !== 'embedded' && t.url && apiUrl(t.url))
      .map((t, i) => [(t.isForced ? 4 : 0) + (t.origin === 'matched' ? 0 : 2), i, t])
      .sort((a, b) => a[0] - b[0] || a[1] - b[1])
      .map(([, , t]) => t);
  }).filter((pool) => pool.length > 0);

  const chosen = [];
  const seenUrls = new Set();
  let round = 0;
  while (chosen.length < 3) {
    let added = false;
    for (const pool of pools) {
      if (chosen.length >= 3) break;
      const t = pool[round];
      if (!t) continue;
      const url = apiUrl(t.url);
      if (!url || seenUrls.has(url)) continue;
      seenUrls.add(url);
      chosen.push({
        language: t.language,
        label: tongueName(t.language) || t.language,
        url,
        headers: source.subtitleHeaders(t.url),
      });
      added = true;
    }
    if (!added) break;
    round += 1;
  }
  return chosen;
}

function buildKeepPayload({ key, profileId, title: t, season, episode: ep, playData, stream }) {
  const art = artOf(t, { view: 'phone' });
  const picSrc = ep ? (ep.still || art.card || art.small || art.large) : (art.card || art.small || art.large);
  const wideSrc = art.large || art.small || art.card;
  const picture = fullUrl(picSrc);
  const wide = fullUrl(wideSrc);
  const line = ep
    ? (ep.name ? `${placeOf({ s: season, e: ep.n })} · ${ep.name}` : placeOf({ s: season, e: ep.n }))
    : (t.year || '');
  const runtimeMin = ep ? (ep.runtime || t.runtime || 0) : (t.runtime || 0);
  const expectedSeconds = playData.expectedSeconds > 0 ? playData.expectedSeconds : (runtimeMin ? runtimeMin * 60 : 0);
  const parts = rawPartsOf(playData.parts);

  const info = {
    profile: profileId,
    id: t.id,
    kind: t.kind,
    name: t.name || '',
    year: t.year || '',
    lastYear: t.lastYear || null,
    genres: Array.isArray(t.genres) ? t.genres.slice(0, 6) : [],
    length: Array.isArray(t.length) ? t.length : [],
    runtime: t.runtime ?? null,
    score: t.score ?? null,
    synopsis: t.synopsis || '',
    cast: Array.isArray(t.cast) ? t.cast.slice(0, 6) : [],
    line,
    artKind: t.artKind || 'text',
    artTall: Boolean(t.artTall),
    logoRatio: t.logoRatio ?? null,
    pictureName: baseName(picSrc),
    wideName: baseName(wideSrc),
    pictureUrl: picture,
    wideUrl: wide,
    expectedSeconds,
    watchedBefore: Boolean(playData.watchedBefore),
    parts,
    hiddenInside: playData.hiddenInside,
    ...(ep ? {
      season: Number(season),
      episode: Number(ep.n),
      episodeName: ep.name || '',
      episodeSynopsis: ep.synopsis || '',
      episodeRuntime: ep.runtime || null,
    } : {}),
  };

  return {
    key,
    url: stream,
    bytes: playData.chosenBytes || 0,
    file: playData.chosen,
    title: t.name || '',
    line,
    picture,
    wide,
    length_ms: expectedSeconds > 0 ? Math.round(expectedSeconds * 1000) : 0,
    parts,
    words: selectKeepWords(t.id, playData.subtitles, profileId),
    info,
  };
}

// State queries & UI updates -------------------------------------------------

function stateOf(key) {
  const pend = pending.get(key);
  if (pend && !pend.cancelled) return { state: 'waiting', got: 0, bytes: 0, entry: null };
  const entry = items.get(key);
  if (!entry || !ACTIVE_STATES.has(entry.state)) return { state: 'idle', got: 0, bytes: 0, entry: null };
  return {
    state: entry.state,
    got: Number(entry.got) || 0,
    bytes: Number(entry.bytes) || 0,
    entry,
  };
}

function makeRing(ratio) {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('icon', 'keep-ring');
  const track = document.createElementNS(SVG_NS, 'circle');
  track.setAttribute('cx', '12');
  track.setAttribute('cy', '12');
  track.setAttribute('r', String(RING_R));
  track.classList.add('keep-ring-track');
  const fill = document.createElementNS(SVG_NS, 'circle');
  fill.setAttribute('cx', '12');
  fill.setAttribute('cy', '12');
  fill.setAttribute('r', String(RING_R));
  fill.setAttribute('transform', 'rotate(-90 12 12)');
  fill.setAttribute('stroke-dasharray', RING_C.toFixed(2));
  fill.setAttribute('stroke-dashoffset', (RING_C * (1 - ratio)).toFixed(2));
  fill.classList.add('keep-ring-fill');
  svg.append(track, fill);
  return svg;
}

// The one line under an arrow or a ring, only when somebody has to know why it stands still.
function noteOf(key, state) {
  if (state === 'wifi') return tr('keep.wifi');
  if (state === 'full') return tr('keep.full');
  if (state === 'address') return addressAgain.has(key) ? tr('keep.later') : '';
  if (state === 'idle' && items.get(key)?.state === 'failed') return tr('keep.failed');
  return '';
}

function paintControl(ctrl) {
  const { key, btn, note } = ctrl;
  const { state, got, bytes } = stateOf(key);
  btn.dataset.keep = state;

  if (note) {
    const line = noteOf(key, state);
    note.textContent = line;
    note.hidden = !line;
  }

  if (state === 'idle') {
    btn.setAttribute('aria-label', tr('download'));
    btn.replaceChildren(icon('download'));
    return;
  }

  if (state === 'done') {
    btn.setAttribute('aria-label', tr('keep.onPhone'));
    btn.replaceChildren(icon('phoneOn'));
    return;
  }

  // Ring states: waiting, wifi, coming, address, full.
  const ratio = bytes > 0 ? Math.max(0, Math.min(1, got / bytes)) : 0;
  const label = state === 'wifi' ? tr('keep.wifi') : state === 'full' ? tr('keep.full') : tr('keep.stop');
  btn.setAttribute('aria-label', label);
  const existingFill = btn.querySelector('.keep-ring-fill');
  if (existingFill) {
    existingFill.setAttribute('stroke-dashoffset', (RING_C * (1 - ratio)).toFixed(2));
  } else {
    btn.replaceChildren(makeRing(ratio));
  }
}

function pruneMounted() {
  pruneQueued = false;
  for (const ctrl of [...mounted]) {
    if (!ctrl.btn.isConnected) mounted.delete(ctrl);
  }
}

function schedulePrune() {
  if (pruneQueued) return;
  pruneQueued = true;
  Promise.resolve().then(pruneMounted);
}

function doneSignOf(entries) {
  return entries
    .map((entry) => `${entry.key}:${entry.info?.profile ?? ''}:${Number(entry.bytes) || Number(entry.got) || 0}:${Number(entry.added_ms) || 0}`)
    .sort()
    .join('|');
}

function doneSig(profileId = null, titleId = null) {
  const list = titleId ? doneEntriesForTitle(titleId, profileId) : doneEntries(profileId);
  return doneSignOf(list);
}

function notify(key = null) {
  for (const ctrl of [...mounted]) {
    if (!ctrl.btn.isConnected) { mounted.delete(ctrl); continue; }
    if (!key || ctrl.key === key) paintControl(ctrl);
  }
  const nextDone = doneSignOf(doneEntries(null));
  if (nextDone === lastDoneSign) return;
  lastDoneSign = nextDone;
  for (const fn of [...listeners]) {
    try { fn(key); } catch { /* isolate listener errors */ }
  }
}

// Actions: start, stop, remove, now, address refresh -------------------------

async function startKeep({ title: t, season = null, episode: ep = null }, view) {
  if (!canKeepDownload()) {
    showNotice(view, tr('status.away'));
    return;
  }
  const profileId = store.profileId;
  if (!profileId || !t?.id) return;
  const s = season != null ? Number(season) : null;
  const e = ep?.n != null ? Number(ep.n) : null;
  const key = keepKey(t.id, s, e);
  if (stateOf(key).state !== 'idle') return;

  const job = { cancelled: false, playId: null, timer: null, profileId };
  pending.set(key, job);
  notify(key); // Immediately paint the empty ring before any network response.

  const route = { name: 'play', id: t.id, s, e };
  const abilities = deviceAbilities();
  let res = await source.playStart(profileId, route, { keep: true, canPlay: abilities });
  while (!job.cancelled && res.ok && res.status === 'searching' && res.playId) {
    job.playId = res.playId;
    await new Promise((resolve) => { job.timer = setTimeout(resolve, KEEP_POLL_MS); });
    job.timer = null;
    if (job.cancelled) return;
    res = await source.playPoll(profileId, job.playId);
  }
  if (job.cancelled) {
    if (res?.ok && res.status === 'searching' && res.playId) source.playCancel(profileId, res.playId);
    return;
  }

  const stream = res?.ok && res.status === 'ready' ? safePlayUrl(res.data?.stream) : null;
  if (!stream || !res.data?.chosen) {
    pending.delete(key);
    notify(key);
    showNotice(view, tr('keep.none'));
    return;
  }

  const payload = buildKeepPayload({ key, profileId, title: t, season: s, episode: ep, playData: res.data, stream });
  pending.delete(key);
  if (items.get(key)?.state === 'failed') appKeepStop(key); // what went wrong before is no beginning to go on from
  if (!appKeep(payload)) {
    notify(key);
    showNotice(view, tr('keep.none'));
    return;
  }
  // If app did not emit synchronously inside keep(), hold 'waiting' so the ring stays visible until events arrive.
  if (!items.has(key) || !ACTIVE_STATES.has(items.get(key)?.state)) {
    items.set(key, {
      key,
      file: payload.file,
      state: 'waiting',
      bytes: payload.bytes,
      got: 0,
      added_ms: Date.now(),
      info: payload.info,
      picture: payload.picture,
      words: [],
    });
  }
  notify(key);
}

function stopKeep(key) {
  const job = pending.get(key);
  if (job) {
    job.cancelled = true;
    clearTimeout(job.timer);
    job.timer = null;
    if (job.playId && job.profileId) source.playCancel(job.profileId, job.playId);
    pending.delete(key);
  }
  forgetAgain(key);
  addressSameFile.delete(key);
  if (items.has(key)) {
    const prev = items.get(key);
    items.delete(key);
    if (prev?.state === 'done') appKeepRemove(key);
    else appKeepStop(key);
  }
  notify(key);
}

function removeKeep(key) {
  forgetAgain(key);
  addressSameFile.delete(key);
  items.delete(key);
  pending.delete(key);
  appKeepRemove(key);
  notify(key);
}

function keepNow(key) {
  appKeepNow(key);
}

function noteAddressBreak(key, file, now = Date.now()) {
  if (!key || !file) return;
  const rec = addressSameFile.get(key);
  if (!rec || rec.file !== file) {
    addressSameFile.delete(key);
    return;
  }
  if (!rec.givenAt) return;
  if (now - rec.givenAt < ADDRESS_COOLDOWN_MS) rec.quickBreaks += 1;
  else rec.quickBreaks = 0;
  rec.givenAt = 0;
}

async function refreshAddress(entry, { isStartup = false, afterCooldown = false } = {}) {
  if (!entry?.key || !entry.file) return;
  if (offline || !onlineKnown || !source.isConnected() || !source.can('keep')) return;
  const key = entry.key;
  if (addressInFlight.has(key)) return;
  const now = Date.now();
  const prevAt = lastAddressAt.get(key) ?? 0;
  if (!isStartup && !afterCooldown && prevAt && now - prevAt < ADDRESS_COOLDOWN_MS) {
    askAgainLater(key, Math.max(1000, ADDRESS_COOLDOWN_MS - (now - prevAt) + 50), { afterCooldown: true });
    return;
  }

  const { id, s, e } = parseKeepKey(key);
  const info = entry.info && typeof entry.info === 'object' ? entry.info : {};
  const profileId = info.profile || store.profileId;
  if (!id || !profileId) return;

  const rec = addressSameFile.get(key);
  const skipSame = Boolean(rec && rec.file === entry.file && rec.quickBreaks >= ADDRESS_SAME_MAX);

  lastAddressAt.set(key, now);
  addressInFlight.add(key);
  try {
    // First the same file at a new address, so that what is already there stays.
    // If that file is gone or two new addresses for it broke within a minute, ask for another one.
    let res = skipSame
      ? await askAddress(key, profileId, { id, s, e }, null)
      : await askAddress(key, profileId, { id, s, e }, entry.file);
    if (!skipSame && res?.ok && res.status !== 'ready') {
      res = await askAddress(key, profileId, { id, s, e }, null);
    }
    if (!res) return;
    const stream = res.ok && res.status === 'ready' ? safePlayUrl(res.data?.stream) : null;
    if (!stream) {
      askAgainLater(key);
      return;
    }

    const nextFile = res.data.chosen || entry.file;
    const payload = {
      key,
      url: stream,
      bytes: res.data.chosenBytes || entry.bytes || 0,
      file: nextFile,
      title: info.name || '',
      line: info.line || '',
      picture: fullUrl(info.pictureUrl || entry.picture),
      wide: fullUrl(info.wideUrl),
      length_ms: res.data.expectedSeconds > 0
        ? Math.round(res.data.expectedSeconds * 1000)
        : Math.round((Number(info.expectedSeconds) || 0) * 1000),
      parts: rawPartsOf(res.data.parts?.length ? res.data.parts : (info.parts || [])),
      words: selectKeepWords(id, res.data.subtitles, profileId),
      info: { ...info, hiddenInside: res.data.hiddenInside },
    };
    const prevBreaks = rec && rec.file === nextFile ? rec.quickBreaks : 0;
    addressSameFile.set(key, { file: nextFile, givenAt: Date.now(), quickBreaks: prevBreaks });
    forgetAgain(key);
    if (!appKeep(payload)) askAgainLater(key);
    else notify(key);
  } finally {
    addressInFlight.delete(key);
  }
}

// The answer of the service about one file, or about any without `file`. Null: the download was stopped meanwhile.
async function askAddress(key, profileId, { id, s, e }, file) {
  let res = await source.playStart(profileId, { name: 'play', id, s, e }, {
    keep: true, file, canPlay: deviceAbilities(), quiet: true,
  });
  while (res.ok && res.status === 'searching' && res.playId) {
    await new Promise((resolve) => setTimeout(resolve, KEEP_POLL_MS));
    if (items.get(key)?.state !== 'address') {
      source.playCancel(profileId, res.playId);
      return null;
    }
    res = await source.playPoll(profileId, res.playId, { quiet: true });
  }
  return items.get(key)?.state === 'address' ? res : null;
}

function askAgainLater(key, delayMs = ADDRESS_AGAIN_MS, { afterCooldown = false } = {}) {
  clearTimeout(addressAgain.get(key));
  addressAgain.set(key, setTimeout(() => {
    addressAgain.delete(key);
    const entry = items.get(key);
    if (entry?.state === 'address') refreshAddress(entry, { afterCooldown });
  }, delayMs));
  notify(key);
}

function forgetAgain(key) {
  clearTimeout(addressAgain.get(key));
  addressAgain.delete(key);
}

function checkAddresses({ isStartup = false } = {}) {
  if (!isPhoneApp() || offline || !onlineKnown || !source.can('keep')) return;
  for (const entry of [...items.values()]) {
    if (entry?.state === 'address') refreshAddress(entry, { isStartup });
  }
}

function menuItems(key) {
  const { state } = stateOf(key);
  if (state === 'done') return [{ label: tr('keep.remove'), act: () => removeKeep(key) }];
  if (state === 'wifi') {
    return [
      { label: tr('keep.now'), act: () => keepNow(key) },
      { label: tr('keep.stop'), act: () => stopKeep(key) },
    ];
  }
  if (state === 'waiting' || state === 'coming' || state === 'address' || state === 'full') {
    return [{ label: tr('keep.stop'), act: () => stopKeep(key) }];
  }
  return [];
}

function createButton({ title: t, season = null, episode: ep = null, inline = false }, view) {
  const key = keepKey(t.id, season, ep?.n ?? null);
  const heading = ep ? `${ep.n}. ${ep.name ?? ''}` : (t.name ?? '');
  const note = el('p', { class: 'keep-note', hidden: true });
  const btn = el('button', {
    type: 'button',
    class: inline ? 'btn btn-keep' : 'keep-btn',
    'data-key': key,
    onclick: (event) => {
      event.stopPropagation();
      const cur = stateOf(key).state;
      if (cur === 'idle') {
        startKeep({ title: t, season, episode: ep }, view);
        return;
      }
      const buttons = menuItems(key);
      if (!buttons.length) return;
      openAsk(view, { heading, name: heading, kind: 'is-list', at: 0, from: btn, buttons });
    },
  });
  const ctrl = { key, btn, note };
  mounted.add(ctrl);
  schedulePrune();
  paintControl(ctrl);
  return { btn, note };
}

// App sync & events ----------------------------------------------------------

function syncFromApp({ isStartup = false } = {}) {
  if (!appCanKeep()) return;
  const list = appKept();
  items.clear();
  for (const entry of list) {
    if (entry && typeof entry === 'object' && entry.key) {
      items.set(entry.key, entry);
      if (pending.has(entry.key) && ACTIVE_STATES.has(entry.state)) pending.delete(entry.key);
    }
  }
  if (isStartup) {
    lastDoneSign = doneSignOf(doneEntries(null));
    if (source.can('keep')) {
      startupAddressChecked = true;
      checkAddresses({ isStartup: true });
    }
  }
}

// Somebody is back: a file may have been thrown away in the gallery meanwhile, or a download stopped.
function lookAgain() {
  const sign = () => [...items.values()].map((entry) => `${entry.key} ${entry.state} ${entry.got}`).join();
  const before = sign();
  syncFromApp();
  if (sign() !== before) notify();
  checkAddresses();
}

function handleKeptEvent(entry) {
  if (!entry || typeof entry !== 'object' || !entry.key) return;
  const key = String(entry.key);
  if (!entry.state || entry.state === 'removed' || entry.state === 'stopped') {
    items.delete(key);
    pending.delete(key);
  } else {
    items.set(key, entry);
    pending.delete(key);
  }
  if (entry.state === 'address') {
    noteAddressBreak(key, entry.file);
    refreshAddress(entry);
  } else {
    forgetAgain(key);
    if (!entry.state || entry.state === 'done' || entry.state === 'removed' || entry.state === 'stopped' || entry.state === 'failed') {
      addressSameFile.delete(key);
    }
  }
  notify(key);
}

// Kept titles, My list row, offline title page & playback helpers ------------

function doneEntries(profileId = null) {
  const out = [];
  for (const entry of items.values()) {
    if (entry?.state !== 'done') continue;
    if (profileId && entry.info?.profile && entry.info.profile !== profileId) continue;
    out.push(entry);
  }
  return out;
}

function formatSize(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return '';
  if (bytes >= 1e9) return tr('keep.gb', { n: decimal((bytes / 1e9).toFixed(1)) });
  return tr('keep.mb', { n: String(Math.max(1, Math.round(bytes / 1e6))) });
}

function formatSummary(entries) {
  let movies = 0;
  let episodes = 0;
  let totalBytes = 0;
  for (const entry of entries) {
    const parsed = parseKeepKey(entry.key);
    if (parsed.s != null) episodes += 1;
    else movies += 1;
    totalBytes += Number(entry.bytes) || Number(entry.got) || 0;
  }
  return [
    movies > 0 && tr('keep.movies', { n: movies }),
    episodes > 0 && tr('episodes', { n: episodes }),
    formatSize(totalBytes),
  ].filter(Boolean).join(', ');
}

// What the page of a kept film says about its length. What it said on the day it was kept can be old by now.
// null: worked out from `runtime` and the place when it is drawn.
function movieLength(id, info, entry) {
  const place = store.progress(id);
  if (info.runtime || Number.isFinite(place?.minutesLeft)) return null;
  const minutes = (entry?.length_ms > 0 ? entry.length_ms / 1000 : Number(info.expectedSeconds) || 0) / 60;
  if (!(minutes > 0)) return (Array.isArray(info.length) ? info.length : []).filter((part) => part?.key !== 'time_left');
  return [place?.at > 0 ? { key: 'time_left', minutes: minutes * (1 - place.at) } : { key: 'duration', minutes: Math.max(1, Math.round(minutes)) }];
}

function titleFromEntry(entry, { offlineOnly = false } = {}) {
  const info = entry?.info && typeof entry.info === 'object' ? entry.info : {};
  const parsed = parseKeepKey(entry?.key);
  const id = info.id || parsed.id;
  const kind = info.kind === 'series' || parsed.s != null ? 'series' : 'movie';
  const pic = entry?.picture || null;
  const wide = entry?.wide || pic;
  const artKind = kind === 'movie' && info.artKind === 'titled' && pic ? 'titled' : 'text';
  const keptLength = Array.isArray(info.length) ? info.length : [];
  return {
    id,
    kind,
    name: info.name || id,
    year: info.year || '',
    lastYear: info.lastYear || null,
    genres: Array.isArray(info.genres) ? info.genres : [],
    length: offlineOnly && kind === 'movie' ? movieLength(id, info, entry) : keptLength,
    runtime: info.runtime ?? null,
    score: info.score ?? null,
    chart: null,
    synopsis: info.synopsis || '',
    trailer: null,
    cast: Array.isArray(info.cast) ? info.cast : [],
    artKind,
    artTall: Boolean(info.artTall),
    card: pic,
    clean: pic,
    poster: null,
    logo: null,
    logoRatio: info.logoRatio ?? null,
    wide,
    heroTv: null,
    heroPick: null,
    heroDesktop: null,
    heroPhone: wide,
    place: null,
    outOn: null,
    fromService: true,
    isOfflineKept: Boolean(offlineOnly),
  };
}

function doneEntriesForTitle(id, profileId = null) {
  const mine = [];
  const any = [];
  for (const entry of items.values()) {
    if (entry?.state !== 'done') continue;
    if (parseKeepKey(entry.key).id !== id) continue;
    any.push(entry);
    if (!profileId || !entry.info?.profile || entry.info.profile === profileId) mine.push(entry);
  }
  return mine.length ? mine : any;
}

function buildOfflineSeasons(id, entries) {
  const bySeason = new Map();
  const sorted = entries
    .map((entry) => ({ entry, ...parseKeepKey(entry.key) }))
    .filter((x) => x.s != null && x.e != null)
    .sort((a, b) => a.s - b.s || a.e - b.e);
  for (const { entry, s, e } of sorted) {
    const info = entry.info && typeof entry.info === 'object' ? entry.info : {};
    if (!bySeason.has(s)) bySeason.set(s, []);
    const local = offlinePlace(store.profileId, { id, s, e });
    const dur = local?.total || (entry.length_ms > 0 ? entry.length_ms / 1000 : 0) || info.expectedSeconds || (info.episodeRuntime ? info.episodeRuntime * 60 : 0);
    const at = local && dur > 0 ? Math.min(1, local.at / dur) : 0;
    const isWatched = store.isEpisodeWatched(id, s, e) || at >= 0.9;
    bySeason.get(s).push({
      n: e,
      season: s,
      name: info.episodeName || '',
      synopsis: info.episodeSynopsis || '',
      runtime: info.episodeRuntime || null,
      still: entry.picture || null,
      isWatched,
      at: isWatched ? 0 : (local && local.at >= 5 ? at : 0),
    });
  }
  return [...bySeason.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([n, episodes]) => ({ n, count: episodes.length, watched: episodes.filter((ep) => ep.isWatched).length, episodes }));
}

function firstUnwatchedIn(seasons) {
  for (const season of seasons) {
    for (const ep of season.episodes ?? []) {
      if (!ep.isWatched) return { season: season.n, episode: ep.n, at: ep.at || 0 };
    }
  }
  const first = seasons[0]?.episodes?.[0];
  return first ? { season: seasons[0].n, episode: first.n, at: 0 } : null;
}

function keptRowData(profileId) {
  const entries = doneEntries(profileId);
  if (!entries.length) return null;
  const groups = new Map();
  for (const entry of entries) {
    const id = parseKeepKey(entry.key).id;
    if (!id) continue;
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(entry);
  }
  const ordered = [...groups.entries()].sort(([, a], [, b]) => {
    const maxA = Math.max(...a.map((x) => Number(x.added_ms) || 0));
    const maxB = Math.max(...b.map((x) => Number(x.added_ms) || 0));
    return maxB - maxA;
  });
  const list = ordered.map(([id, group]) => {
    const newest = [...group].sort((a, b) => (Number(b.added_ms) || 0) - (Number(a.added_ms) || 0))[0];
    if (!offline) {
      const known = source.title(id);
      if (known) return known;
    }
    const t = titleFromEntry(newest, { offlineOnly: offline });
    if (t.kind === 'series') {
      const seasons = buildOfflineSeasons(id, group);
      if (seasons.length) {
        t.seasons = seasons;
        t.play = firstUnwatchedIn(seasons);
      }
    }
    return t;
  });
  return { items: list, summary: formatSummary(entries) };
}

function offlineSummary(id) {
  const entries = doneEntriesForTitle(id, store.profileId);
  if (!entries.length) return null;
  const t = titleFromEntry(entries[0], { offlineOnly: offline });
  if (t.kind === 'series') {
    const seasons = buildOfflineSeasons(id, entries);
    if (seasons.length) {
      t.seasons = seasons;
      t.play = firstUnwatchedIn(seasons);
    }
  }
  return t;
}

function offlineTitleDetail(id) {
  const entries = doneEntriesForTitle(id, store.profileId);
  if (!entries.length) return null;
  const t = titleFromEntry(entries[0], { offlineOnly: true });
  if (t.kind === 'series') {
    const seasons = buildOfflineSeasons(id, entries);
    if (!seasons.length) return null;
    t.seasons = seasons;
    t.play = firstUnwatchedIn(seasons) ?? { season: seasons[0].n, episode: seasons[0].episodes[0].n, at: 0 };
    const initialSeason = seasons.find((s) => s.n === t.play.season) ?? seasons[0];
    return {
      id,
      title: t,
      cast: t.cast,
      isSaved: false,
      isWatched: false,
      isDisliked: false,
      play: t.play,
      seasons,
      season: initialSeason.n,
      episodes: initialSeason.episodes,
      isSimilarReady: true,
      similar: [],
    };
  }
  return {
    id,
    title: t,
    cast: t.cast,
    isSaved: false,
    isWatched: store.isTitleWatched(id),
    isDisliked: false,
    play: { at: 0 },
    seasons: null,
    season: null,
    episodes: [],
    isSimilarReady: true,
    similar: [],
  };
}

function playable(route) {
  if (!route?.id || !enabled()) return null;
  const key = keepKey(route.id, route.s ?? null, route.e ?? null);
  const entry = items.get(key);
  return entry?.state === 'done' ? entry : null;
}

function firstKeptEpisode(id) {
  const entries = doneEntriesForTitle(id, store.profileId)
    .map((entry) => ({ entry, ...parseKeepKey(entry.key) }))
    .filter((x) => x.s != null && x.e != null)
    .sort((a, b) => a.s - b.s || a.e - b.e);
  if (!entries.length) return null;
  const pick = entries.find((x) => !store.isEpisodeWatched(id, x.s, x.e)) ?? entries[0];
  return { s: pick.s, e: pick.e };
}

function stepKeptEpisode(route, dir) {
  if (!route?.id || route.s == null || route.e == null) return null;
  const sorted = doneEntriesForTitle(route.id, null)
    .map((entry) => ({ entry, ...parseKeepKey(entry.key) }))
    .filter((x) => x.s != null && x.e != null)
    .sort((a, b) => a.s - b.s || a.e - b.e);
  const found = dir > 0
    ? sorted.find((x) => x.s > route.s || (x.s === route.s && x.e > route.e))
    : [...sorted].reverse().find((x) => x.s < route.s || (x.s === route.s && x.e < route.e));
  if (!found) return null;
  const info = found.entry.info && typeof found.entry.info === 'object' ? found.entry.info : {};
  return {
    route: { name: 'play', id: route.id, s: found.s, e: found.e },
    info: {
      s: found.s,
      e: found.e,
      name: info.episodeName || '',
      synopsis: info.episodeSynopsis || '',
      runtime: info.episodeRuntime || null,
      still: found.entry.picture || null,
    },
  };
}

function keptSubtitles(entry) {
  if (!Array.isArray(entry?.words) || !entry.words.length) return [];
  const byLang = new Map();
  entry.words.forEach((w, i) => {
    if (!w || typeof w !== 'object' || !isKeptPath(w.url)) return;
    const lang = normLang(w.language);
    if (!lang) return;
    if (!byLang.has(lang)) byLang.set(lang, []);
    byLang.get(lang).push({
      id: `kept:${i}:${w.url}`,
      language: lang,
      origin: 'matched',
      how: 'exact',
      index: null,
      track: null,
      url: w.url,
      isForced: false,
      isSdh: false,
      sure: true,
    });
  });
  return [...byLang.entries()].map(([language, tracks]) => ({ language, tracks }));
}

function keptParts(entry) {
  const raw = Array.isArray(entry?.parts) && entry.parts.length
    ? entry.parts
    : (Array.isArray(entry?.info?.parts) ? entry.info.parts : []);
  return raw
    .filter((p) => p && (Number.isFinite(p.start_ms) || Number.isFinite(p.start)))
    .map((p) => (Number.isFinite(p.start_ms)
      ? { kind: p.kind === 'ads' ? 'ad' : p.kind, start: p.start_ms / 1000, end: p.end_ms / 1000 }
      : { kind: p.kind === 'ads' ? 'ad' : p.kind, start: p.start, end: p.end }))
    .filter((p) => p.end > p.start);
}

function markGone(key) {
  if (!key) return;
  forgetAgain(key);
  addressSameFile.delete(key);
  items.delete(key);
  pending.delete(key);
  notify(key);
}

function lastProfileId() {
  let newest = null;
  for (const entry of items.values()) {
    const pid = entry?.info?.profile;
    if (!pid) continue;
    const at = Number(entry.added_ms) || 0;
    if (!newest || at > newest.at) newest = { pid, at };
  }
  return newest?.pid ?? null;
}

// Offline <-> Online mode transitions ----------------------------------------

function clearFirstAnswer() {
  clearTimeout(firstAnswerTimer);
  firstAnswerTimer = null;
}

function watchFirstAnswer() {
  clearFirstAnswer();
  if (!canOffline() || offline || !onlineKnown || source.hasAnswered() || !appRef || appRef.isConnecting) return;
  firstAnswerTimer = setTimeout(() => {
    firstAnswerTimer = null;
    if (!canOffline() || offline || !onlineKnown || source.hasAnswered() || !appRef || appRef.isConnecting) return;
    if (!source.isAway()) source.noteAway();
    else enterOfflineMode();
  }, FIRST_ANSWER_MS);
}

function ensurePersonForOffline(savedProfileId = null) {
  const pid = store.profileId || savedProfileId || getSavedProfileId?.() || lastProfileId() || store.people[0]?.id || 'offline';
  if (!store.person(pid)) store.ensureOfflineProfile(pid, lastLanguage() || deviceLanguage());
  store.profileId = pid;
  // Load places that reached this phone while online: Home, or the page of the title itself when that was read later.
  // After that newer places made on this phone win.
  const cachedHome = source.cachedHome(pid);
  if (cachedHome) store.syncHomeProgress(pid, cachedHome);
  const seen = new Set();
  for (const entry of doneEntries(pid)) {
    const { id } = parseKeepKey(entry.key);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const page = source.cachedTitleState(pid, id);
    if (page && (!cachedHome || page.keptAt > cachedHome.keptAt)) store.syncTitleDetail(pid, page, { isFresh: true });
  }
  hydrateOfflinePlaces(pid);
  return pid;
}

// Without internet from the start: straight to what is on the phone. When the line drops while somebody is looking
// around, the page stays as it is (`stay`), with one line on top; only the next step leads to what is on the phone.
function enterOfflineMode({ initial = false, savedProfileId = null, stay = false } = {}) {
  if (!canOffline()) return false;
  clearFirstAnswer();
  offline = true;
  pendingOnlineReturn = false;
  knock();
  if (initial) {
    enteredOfflineFrom = true;
    show(true);
    ensurePersonForOffline(savedProfileId);
    return true;
  }
  if (store.profileId) hydrateOfflinePlaces(store.profileId);
  appRef?.ui?.player?.syncEpisodeButtons?.();
  onOfflineVisual?.(true);
  if (!appRef || !appRef.ui || appRef.isConnecting || appRef.ui?.player || isShown) return true;
  if (appRef.isOpening) {
    ensurePersonForOffline(savedProfileId);
    appRef.isOpening = false;
    enteredOfflineFrom = true;
    appRef.stack = [{ route: { name: 'saved' }, snap: null }];
    appRef.draw();
    return true;
  }
  if (!stay) appRef.draw({ quiet: true }); // beforeDraw chooses the page
  return true;
}

function show(next) {
  isShown = next;
  onOfflineVisual?.(offline);
}

// The phone says there is internet, but only an answer of Couch itself proves it.
function knock(turn = 0) {
  clearTimeout(knockTimer);
  knockTimer = null;
  if (!offline || !onlineKnown) return;
  knockTimer = setTimeout(async () => {
    knockTimer = null;
    const res = await source.health({ wait: KNOCK_WAIT_MS });
    if (!offline || !onlineKnown) return;
    if (res.ok) {
      source.noteOnline();
      leaveOfflineMode();
    } else knock(Math.min(turn + 1, KNOCKS_MS.length - 1));
  }, KNOCKS_MS[turn]);
}

function applyOnlineReturn() {
  if (!appRef || !appRef.ui || appRef.isConnecting || offline || !pendingOnlineReturn) return false;
  if (appRef.ui?.player || appRef.ui?.ask) return false;
  pendingOnlineReturn = false;
  const wasAuto = enteredOfflineFrom;
  enteredOfflineFrom = false;
  const top = appRef.here?.route;
  if (wasAuto && top?.name === 'saved' && appRef.stack.length === 1) {
    appRef.stack = [{ ...HOME }];
    appRef.draw();
  } else if (appRef.stack[0]?.route?.name !== 'home') {
    appRef.stack = [{ ...HOME }, ...appRef.stack.slice(1)];
    appRef.draw({ quiet: true });
  } else {
    appRef.draw({ quiet: true });
  }
  onBackOnlineRefresh?.();
  return true;
}

function leaveOfflineMode() {
  const wasOffline = offline;
  const wasShown = isShown;
  clearFirstAnswer();
  clearTimeout(knockTimer);
  knockTimer = null;
  offline = false;
  show(false);
  appRef?.ui?.player?.syncEpisodeButtons?.();
  flushOfflinePlaces();
  checkAddresses();
  if (!wasOffline || !appRef || !appRef.ui || appRef.isConnecting) return;
  if (!wasShown && !appRef.ui?.player) {
    onBackOnlineRefresh?.(); // the page never went away
    return;
  }
  if (appRef.ui?.player || appRef.ui?.ask) {
    pendingOnlineReturn = true;
    if (!source.can('keep')) source.health().then(() => onHealthReady());
    return;
  }
  pendingOnlineReturn = true;
  applyOnlineReturn();
}

function handleOnlineEvent(isNowOnline) {
  onlineKnown = Boolean(isNowOnline);
  if (!isPhoneApp()) return;
  if (!onlineKnown) {
    clearTimeout(knockTimer);
    enterOfflineMode({ stay: true });
    return;
  }
  if (offline) knock();
  else {
    source.noteOnline();
    flushOfflinePlaces();
  }
}

function handleSourceStatus(away) {
  if (!isPhoneApp()) return;
  if (away) {
    // Once Couch has answered, a question that fails is only a bad moment: the line on top says it.
    if (!source.hasAnswered() && canOffline()) enterOfflineMode();
    return;
  }
  clearFirstAnswer();
  if (onlineKnown && offline) leaveOfflineMode();
  else if (onlineKnown) flushOfflinePlaces();
}

function beforeDraw(caller = null) {
  if (!appRef || (caller && caller !== appRef) || appRef.isConnecting || !isPhoneApp()) return;
  const route = appRef.here?.route;
  if (!route || route.name === 'play') return;
  if (offline) {
    if (!isShown) show(true);
    if (route.name === 'title' && doneEntriesForTitle(route.id, store.profileId).length > 0) {
      if (appRef.stack[0]?.route?.name !== 'saved') {
        enteredOfflineFrom = true;
        appRef.stack = [{ route: { name: 'saved' }, snap: null }, appRef.stack[appRef.stack.length - 1]];
      }
      return;
    }
    if (route.name !== 'saved') {
      enteredOfflineFrom = true;
      appRef.stack = [{ route: { name: 'saved' }, snap: null }];
    }
    return;
  }
  if (pendingOnlineReturn) {
    pendingOnlineReturn = false;
    const wasAuto = enteredOfflineFrom;
    enteredOfflineFrom = false;
    if (wasAuto && appRef.stack.length === 1 && route.name === 'saved') {
      appRef.stack = [{ ...HOME }];
    } else if (appRef.stack[0]?.route?.name !== 'home') {
      appRef.stack = [{ ...HOME }, ...appRef.stack.slice(1)];
    }
    onBackOnlineRefresh?.();
  }
}

function onMenuClosed() {
  // Wait a microtask so an action inside the menu (e.g. Play) runs before deciding what updates.
  Promise.resolve().then(() => {
    if (pendingOnlineReturn && !offline && applyOnlineReturn()) return;
    appRef?.ui?.flushKeep?.();
  });
}

// Lifecycle ------------------------------------------------------------------

function start(app, { onOffline = null, onOnline = null, savedProfileId = null } = {}) {
  appRef = app;
  onOfflineVisual = onOffline;
  onBackOnlineRefresh = onOnline;
  getSavedProfileId = typeof savedProfileId === 'function' ? savedProfileId : null;
  clearFirstAnswer();
  onlineKnown = appOnline();
  offline = false;
  isShown = false;
  pendingOnlineReturn = false;
  enteredOfflineFrom = false;
  startupAddressChecked = false;
  lastDoneSign = '';
  syncFromApp({ isStartup: true });

  if (appCanKeep()) {
    unsubs.push(onKeptEvent((entry) => handleKeptEvent(entry)));
    unsubs.push(onOnlineEvent((payload) => {
      if (payload && typeof payload.online === 'boolean') handleOnlineEvent(payload.online);
    }));
  }
  const addWin = typeof globalThis.addEventListener === 'function' ? globalThis.addEventListener : null;
  const removeWin = typeof globalThis.removeEventListener === 'function' ? globalThis.removeEventListener : null;
  const winOnline = () => { if (appOnline()) handleOnlineEvent(true); };
  const winOffline = () => { handleOnlineEvent(false); };
  const docVis = () => {
    if (typeof document !== 'undefined' && document.visibilityState === 'visible') {
      if (appCanKeep()) lookAgain();
      if (onlineKnown && !offline) flushOfflinePlaces();
    }
  };
  if (addWin) {
    addWin('online', winOnline);
    addWin('offline', winOffline);
    unsubs.push(() => {
      removeWin?.('online', winOnline);
      removeWin?.('offline', winOffline);
    });
  }
  if (typeof document !== 'undefined' && document.addEventListener) {
    document.addEventListener('visibilitychange', docVis);
    unsubs.push(() => document.removeEventListener('visibilitychange', docVis));
  }
}

function onHealthReady() {
  if (!isPhoneApp()) return;
  if (source.hasAnswered()) clearFirstAnswer();
  if (source.can('keep')) {
    if (!startupAddressChecked) {
      startupAddressChecked = true;
      checkAddresses({ isStartup: true });
    }
    flushOfflinePlaces();
  }
}

function reset() {
  for (const job of pending.values()) clearTimeout(job.timer);
  for (const off of unsubs) off?.();
  unsubs = [];
  items.clear();
  pending.clear();
  lastAddressAt.clear();
  addressSameFile.clear();
  addressInFlight.clear();
  for (const timer of addressAgain.values()) clearTimeout(timer);
  addressAgain.clear();
  mounted.clear();
  listeners.clear();
  flushingProfiles.clear();
  appRef = null;
  onOfflineVisual = null;
  onBackOnlineRefresh = null;
  getSavedProfileId = null;
  clearFirstAnswer();
  clearTimeout(knockTimer);
  knockTimer = null;
  offline = false;
  isShown = false;
  onlineKnown = true;
  pendingOnlineReturn = false;
  enteredOfflineFrom = false;
  startupAddressChecked = false;
  lastDoneSign = '';
  pruneQueued = false;
}

function clearStorage() {
  try { localStorage.removeItem?.(OFFLINE_PLACES_KEY); } catch { /* ignore */ }
}

export const keep = {
  start,
  reset,
  clearStorage,
  hasApp: () => appCanKeep(),
  enabled,
  canOffline,
  isOffline: () => Boolean(offline && isPhoneApp()),
  isOfflineShown: () => Boolean(offline && isShown && isPhoneApp()),
  isOnline: () => Boolean(onlineKnown),
  enterOfflineMode,
  watchFirstAnswer,
  onSourceStatus: handleSourceStatus,
  onHealthReady,
  onMenuClosed,
  beforeDraw,
  onChange(fn) {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  doneSig,
  prune: pruneMounted,
  mountedCount: () => mounted.size,
  stateOf,
  menuItems,
  button: createButton,
  stop: stopKeep,
  remove: removeKeep,
  now: keepNow,
  markGone,
  doneEntries,
  doneEntriesForTitle,
  keptRowData,
  offlineSummary,
  offlineTitleDetail,
  titleFromEntry,
  playable,
  firstKeptEpisode,
  nextKeptEpisode: (route) => stepKeptEpisode(route, 1),
  prevKeptEpisode: (route) => stepKeptEpisode(route, -1),
  keptSubtitles,
  keptParts,
  lastProfileId,
  saveOfflinePlace,
  forgetOfflinePlace,
  readOfflinePlaces,
  offlinePlace,
  hasUnsentPlace,
  flushOfflinePlaces,
};
