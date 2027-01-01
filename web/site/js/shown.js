// Impression tracking ("what was on screen") and visit id.
// Reports a card visible for a full second once per day, person and title, batched at most every 20s and on leave.
import { source } from './source.js';

const DAY_KEY = 'couch-shown-day';
const VISIBLE_MS = 1000;
const FLUSH_MS = 20000;

function makeVisitId() {
  if (typeof crypto !== 'undefined' && crypto.getRandomValues) {
    const bytes = new Uint8Array(16);
    crypto.getRandomValues(bytes);
    return [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
  }
  let hex = '';
  for (let i = 0; i < 32; i++) hex += Math.floor(Math.random() * 16).toString(16);
  return hex;
}

function todayKey() {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

let currentVisit = makeVisitId();
let seenDay = null;
let seenSet = null;
const pendingByProfile = new Map(); // profileId -> Array<{ row, at, id }>
let flushTimer = null;
let lastFlushAt = 0;

// Active visibility timers for desktop/phone elements and TV window keys.
let observer = null;
const elTimers = new Map(); // Element -> { timer, profileId, item }
const tvTimers = new Map(); // key -> { timer, profileId, item }

function loadSeen() {
  const day = todayKey();
  if (seenDay === day && seenSet) return seenSet;
  seenDay = day;
  seenSet = new Set();
  try {
    const saved = JSON.parse(localStorage.getItem(DAY_KEY));
    if (saved && saved.day === day && Array.isArray(saved.keys)) {
      for (const k of saved.keys) if (typeof k === 'string') seenSet.add(k);
    }
  } catch { /* ignore */ }
  return seenSet;
}

function saveSeen() {
  if (!seenDay || !seenSet) return;
  try {
    localStorage.setItem(DAY_KEY, JSON.stringify({ day: seenDay, keys: [...seenSet] }));
  } catch { /* ignore */ }
}

function scheduleFlush() {
  if (flushTimer) return;
  const elapsed = lastFlushAt ? Date.now() - lastFlushAt : FLUSH_MS;
  const delay = lastFlushAt ? Math.max(0, FLUSH_MS - elapsed) : FLUSH_MS;
  flushTimer = setTimeout(() => {
    flushTimer = null;
    shownTracker.flush({ keepalive: false });
  }, delay);
}

export const visitId = () => currentVisit;

export const shownTracker = {
  record(profileId, item) {
    if (source.isDemo || !source.can('shown') || !profileId || !item?.id || !item?.row) return false;
    const seen = loadSeen();
    const dedupeKey = `${profileId}:${item.id}`;
    if (seen.has(dedupeKey)) return false;
    seen.add(dedupeKey);
    saveSeen();
    if (!pendingByProfile.has(profileId)) pendingByProfile.set(profileId, []);
    pendingByProfile.get(profileId).push({
      row: String(item.row),
      at: Math.max(0, Number(item.at) || 0),
      id: String(item.id),
    });
    scheduleFlush();
    return true;
  },

  observeCards(root, profileId) {
    this.stopObserving();
    if (source.isDemo || !source.can('shown') || !profileId || !root) return;
    const cards = [...root.querySelectorAll('[data-shown-id]')];
    if (!cards.length || typeof IntersectionObserver === 'undefined') return;
    observer = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        const el = entry.target;
        const visible = entry.isIntersecting && (entry.intersectionRatio == null || entry.intersectionRatio >= 0.75);
        if (visible) {
          if (elTimers.has(el)) continue;
          const item = {
            row: el.dataset.shownRow ?? el.dataset['shown-row'],
            at: Number(el.dataset.shownAt ?? el.dataset['shown-at'] ?? 0),
            id: el.dataset.shownId ?? el.dataset['shown-id'],
          };
          const timer = setTimeout(() => {
            elTimers.delete(el);
            if (el.isConnected) this.record(profileId, item);
          }, VISIBLE_MS);
          elTimers.set(el, { timer, profileId, item });
        } else if (elTimers.has(el)) {
          clearTimeout(elTimers.get(el).timer);
          elTimers.delete(el);
        }
      }
    }, { threshold: 0.75 });
    for (const card of cards) observer.observe(card);
  },

  // TV uses CSS transforms instead of scroll containers; tv.js tells us which cards are whole in the window.
  observeTv(profileId, visibleItems) {
    if (source.isDemo || !source.can('shown') || !profileId) {
      this.stopTv();
      return;
    }
    const nextKeys = new Map();
    for (const item of visibleItems ?? []) {
      if (!item?.id || !item?.row) continue;
      nextKeys.set(`${profileId}:${item.row}:${item.id}`, item);
    }
    for (const [k, entry] of [...tvTimers]) {
      if (!nextKeys.has(k)) {
        clearTimeout(entry.timer);
        tvTimers.delete(k);
      }
    }
    for (const [k, item] of nextKeys) {
      if (tvTimers.has(k)) continue;
      const timer = setTimeout(() => {
        tvTimers.delete(k);
        this.record(profileId, item);
      }, VISIBLE_MS);
      tvTimers.set(k, { timer, profileId, item });
    }
  },

  stopTv() {
    for (const entry of tvTimers.values()) clearTimeout(entry.timer);
    tvTimers.clear();
  },

  stopObserving() {
    observer?.disconnect();
    observer = null;
    for (const entry of elTimers.values()) clearTimeout(entry.timer);
    elTimers.clear();
    this.stopTv();
  },

  flush({ keepalive = false } = {}) {
    clearTimeout(flushTimer);
    flushTimer = null;
    if (source.isDemo || !source.can('shown') || !pendingByProfile.size) return;
    lastFlushAt = Date.now();
    const batches = [...pendingByProfile.entries()];
    pendingByProfile.clear();
    for (const [profileId, shown] of batches) {
      if (!shown.length) continue;
      try {
        source.sendShown(profileId, { visit: currentVisit, shown }, { keepalive });
      } catch { /* never throw or surface errors */ }
    }
  },

  reset({ clearStorage = false } = {}) {
    this.stopObserving();
    clearTimeout(flushTimer);
    flushTimer = null;
    pendingByProfile.clear();
    lastFlushAt = 0;
    currentVisit = makeVisitId();
    seenDay = null;
    seenSet = null;
    if (clearStorage) {
      try { localStorage.removeItem?.(DAY_KEY); } catch { /* ignore */ }
    }
  },
};
