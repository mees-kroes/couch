// Watched state, optimistic toggles, episode checks, and session-lifetime Undo via the service's `before` body.
import { diary } from './diary.js';
import { button, el, icon } from './dom.js';
import { tr } from './language.js';
import { source } from './source.js';
import { store } from './store.js';

const undoByKey = new Map(); // `${profileId}:${titleId}` -> { before, prev }
const tickJobs = new Map(); // `${profileId}:${titleId}` -> { inFlight, server, desired, onPaint, onSettled }
const listeners = new Set();

const keyOf = (profileId, titleId) => `${profileId || ''}:${titleId}`;
const notify = (titleId) => { for (const fn of [...listeners]) fn(titleId); };

export function onWatchedChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function clearWatchedUndo() {
  undoByKey.clear();
  tickJobs.clear();
}

export function hasUndo(titleId, profileId = store.profileId) {
  return undoByKey.has(keyOf(profileId, titleId));
}

export function undoEntry(titleId, profileId = store.profileId) {
  return undoByKey.get(keyOf(profileId, titleId)) ?? null;
}

export const isTitleWatched = (titleId) => store.isTitleWatched(titleId);
export const isEpisodeWatched = (titleId, season, ep) => store.isEpisodeWatched(titleId, season, ep);

export function episodeCheck(watched) {
  if (!watched) return null;
  return el('span', { class: 'ep-check', 'aria-hidden': 'true' }, icon('check'));
}

function captureState(titleId) {
  return {
    titleWatched: store.isTitleWatched(titleId),
    episodes: store.watchedEpisodesOf(titleId),
    progress: store.progress(titleId) ? { ...store.progress(titleId) } : null,
  };
}

function restoreState(titleId, snap) {
  if (!snap) return;
  store.setTitleWatched(titleId, snap.titleWatched);
  store.restoreWatchedEpisodes(titleId, snap.episodes);
  if (snap.progress) store.setProgress(titleId, snap.progress);
  else store.removeProgress(titleId);
}

function allLoadedEpisodes(t) {
  const out = new Set();
  for (const s of t?.seasons ?? []) {
    for (const ep of s.episodes ?? []) out.add(`${s.n}/${ep.n}`);
  }
  return out;
}

function episodesUpTo(t, season, ep) {
  const out = store.watchedEpisodesOf(t.id);
  const seasons = t?.seasons ?? [];
  if (seasons.length) {
    for (const s of seasons) {
      if (s.n < season) {
        if (Array.isArray(s.episodes)) {
          for (const item of s.episodes) out.add(`${s.n}/${item.n}`);
        } else if (s.count > 0) {
          for (let n = 1; n <= s.count; n++) out.add(`${s.n}/${n}`);
        }
      } else if (s.n === season) {
        if (Array.isArray(s.episodes)) {
          for (const item of s.episodes) if (item.n <= ep) out.add(`${s.n}/${item.n}`);
        } else {
          for (let n = 1; n <= ep; n++) out.add(`${s.n}/${n}`);
        }
      }
    }
  } else {
    for (let n = 1; n <= ep; n++) out.add(`${season}/${n}`);
  }
  return out;
}

function syncCachesAfterLocal(profileId, titleId, removeContinue) {
  if (source.isDemo || !profileId) return;
  source.patchWatchedCache?.(profileId, titleId, {
    isWatched: store.isTitleWatched(titleId),
    episodes: store.watchedEpisodesOf(titleId),
    removeContinue,
  });
}

function refreshAfterWatched(app, { keepInPlace = false } = {}) {
  if (keepInPlace) return;
  const route = app?.here?.route?.name;
  if (route === 'home' || route === 'saved' || route === 'title') {
    app.keep?.();
    app.draw?.();
  }
}

async function sendWatchedChange(app, t, body, { applyOptimistic, fallbackBefore, keepInPlace = false, onResult = null } = {}) {
  if (!source.can('watched')) return { ok: false, unsupported: true };
  const profileId = store.profileId;
  const titleId = t.id;
  const key = keyOf(profileId, titleId);
  const prevSnap = captureState(titleId);
  const prevUndo = undoByKey.get(key) ?? null;

  applyOptimistic();
  notify(titleId);
  const reqBody = source.isDemo ? { ...body, before_demo: fallbackBefore } : body;
  const req = source.setWatched(profileId, titleId, reqBody);
  refreshAfterWatched(app, { keepInPlace });

  const res = await req;
  if (!res.ok) {
    if (store.profileId === profileId) {
      restoreState(titleId, prevSnap);
      if (prevUndo) undoByKey.set(key, prevUndo);
      else undoByKey.delete(key);
      syncCachesAfterLocal(profileId, titleId, false);
      notify(titleId);
      if (res.unsupported || !keepInPlace) refreshAfterWatched(app, { keepInPlace: false });
      else onResult?.({ ok: false, unsupported: Boolean(res.unsupported) });
    }
    return res;
  }

  const beforeBody = res.before ?? fallbackBefore;
  if (beforeBody) undoByKey.set(key, { before: beforeBody, prev: prevSnap });
  notify(titleId);
  onResult?.({ ok: true, before: beforeBody });
  return { ok: true, before: beforeBody };
}

// Restores the previous watched state for `t` by sending the exact `before` body returned by the service.
export async function undoWatched(app, t, { keepInPlace = false, onResult = null } = {}) {
  const profileId = store.profileId;
  const titleId = t.id;
  const key = keyOf(profileId, titleId);
  const saved = undoByKey.get(key);
  if (!saved) return { ok: false };

  const currentSnap = captureState(titleId);
  undoByKey.delete(key);
  restoreState(titleId, saved.prev);
  syncCachesAfterLocal(profileId, titleId, !saved.prev.progress);
  notify(titleId);
  const req = source.setWatched(profileId, titleId, saved.before);
  refreshAfterWatched(app, { keepInPlace });

  const res = await req;
  if (!res.ok) {
    if (store.profileId === profileId) {
      restoreState(titleId, currentSnap);
      undoByKey.set(key, saved);
      syncCachesAfterLocal(profileId, titleId, false);
      notify(titleId);
      if (!keepInPlace) refreshAfterWatched(app, { keepInPlace: false });
      else onResult?.({ ok: false });
    }
    return res;
  }
  notify(titleId);
  onResult?.({ ok: true, undone: true });
  return { ok: true, undone: true };
}

// Toggles watched for a whole movie or series. If it was already changed on this visit, pressing again runs Undo (`before`).
export function toggleTitleWatched(app, t, opts = {}) {
  const profileId = store.profileId;
  if (hasUndo(t.id, profileId) && !opts.forceAction) {
    return undoWatched(app, t, opts);
  }
  const next = !store.isTitleWatched(t.id);
  const fallbackBefore = { watched: !next };
  return sendWatchedChange(app, t, { watched: next }, {
    ...opts,
    fallbackBefore,
    applyOptimistic() {
      store.setTitleWatched(t.id, next);
      if (t.kind === 'series') {
        if (next) {
          const all = allLoadedEpisodes(t);
          if (all.size) store.restoreWatchedEpisodes(t.id, all);
        } else {
          store.restoreWatchedEpisodes(t.id, new Set());
        }
      }
      if (next) store.removeProgress(t.id);
      syncCachesAfterLocal(profileId, t.id, next);
    },
  });
}

// Marks a halfway title as unwatched ("Forget" in History), taking it out of History and Continue watching.
export function forgetTitle(app, t, opts = {}) {
  const profileId = store.profileId;
  return sendWatchedChange(app, t, { watched: false }, {
    ...opts,
    fallbackBefore: { watched: false },
    applyOptimistic() {
      store.setTitleWatched(t.id, false);
      store.removeProgress(t.id);
      syncCachesAfterLocal(profileId, t.id, true);
    },
  });
}

// Toggles watched for a single episode.
export function toggleEpisodeWatched(app, t, season, ep, opts = {}) {
  const profileId = store.profileId;
  const was = store.isEpisodeWatched(t.id, season, ep);
  const next = !was;
  return sendWatchedChange(app, t, { watched: next, season, episode: ep }, {
    ...opts,
    fallbackBefore: { watched: was, season, episode: ep },
    applyOptimistic() {
      if (was && store.isTitleWatched(t.id)) {
        const all = allLoadedEpisodes(t);
        if (all.size) store.restoreWatchedEpisodes(t.id, all);
        store.setTitleWatched(t.id, false);
      }
      store.setEpisodeWatched(t.id, season, ep, next);
      const all = allLoadedEpisodes(t);
      if (next && all.size && [...all].every((k) => store.watchedEpisodesOf(t.id).has(k))) {
        store.setTitleWatched(t.id, true);
      }
      syncCachesAfterLocal(profileId, t.id, false);
    },
  });
}

// Marks a series watched up through (season, episode).
export function markWatchedUpTo(app, t, season, ep, opts = {}) {
  const profileId = store.profileId;
  return sendWatchedChange(app, t, { up_to: { season, episode: ep } }, {
    ...opts,
    fallbackBefore: { watched: false },
    applyOptimistic() {
      const nextSet = episodesUpTo(t, season, ep);
      store.restoreWatchedEpisodes(t.id, nextSet);
      const all = allLoadedEpisodes(t);
      if (all.size && [...all].every((k) => nextSet.has(k))) {
        store.setTitleWatched(t.id, true);
        store.removeProgress(t.id);
      }
      syncCachesAfterLocal(profileId, t.id, store.isTitleWatched(t.id));
    },
  });
}

// Shared Save/Unsave toggle for the context menu (matches dom.js saveButton optimistic + rollback behavior).
export async function toggleSaveTitle(app, t) {
  if (!source.can('save')) return;
  const profileId = store.profileId;
  const next = store.toggleSaved(t.id);
  const redrawIfNeeded = () => {
    const route = app?.here?.route?.name;
    if (route === 'saved' || route === 'title') {
      app.keep?.();
      app.draw?.();
    }
  };
  if (!source.isDemo && profileId) source.optimisticSave(profileId, t.id, next);
  redrawIfNeeded();
  if (source.isDemo || !profileId) return;
  const res = await source.save(profileId, t.id, next);
  if (!res.ok) {
    if (store.profileId === profileId && store.isSaved(t.id) === next) store.toggleSaved(t.id);
    source.rollbackSave(profileId, t.id);
    redrawIfNeeded();
  }
}

// Ticks or unticks a title in the `which_liked` row. Answers at once, never moves the card,
// serializes requests per card so rapid presses always settle in the last state, and rolls back quietly on refusal.
async function drainTickJob(key, profileId, titleId, job) {
  job.inFlight = true;
  let changed = false;
  try {
    while (job.desired !== job.server) {
      const target = job.desired;
      const body = target ? { watched: true, elsewhere: true } : { watched: false };
      const res = await source.setWatched(profileId, titleId, body);
      if (res.ok) {
        job.server = target;
        changed = true;
      } else {
        if (job.desired === target) {
          job.desired = job.server;
          if (store.profileId === profileId) {
            store.setTitleWatched(titleId, job.server);
            syncCachesAfterLocal(profileId, titleId, false);
            job.onPaint?.(job.server);
            notify(titleId);
          }
        }
        break;
      }
    }
  } finally {
    job.inFlight = false;
    if (job.desired === job.server) {
      tickJobs.delete(key);
    } else {
      drainTickJob(key, profileId, titleId, job);
      return;
    }
  }
  if (changed && store.profileId === profileId) job.onSettled?.();
}

export function toggleElsewhereTick(app, t, { onPaint = null, onSettled = null } = {}) {
  if (!source.can('elsewhere')) return false;
  const profileId = store.profileId;
  if (!profileId || !t?.id) return false;
  const titleId = t.id;
  const key = keyOf(profileId, titleId);
  const current = store.isTitleWatched(titleId);
  const next = !current;

  let job = tickJobs.get(key);
  if (!job) {
    job = { inFlight: false, server: current, desired: next, onPaint, onSettled };
    tickJobs.set(key, job);
  } else {
    job.desired = next;
    if (onPaint) job.onPaint = onPaint;
    if (onSettled) job.onSettled = onSettled;
  }

  store.setTitleWatched(titleId, next);
  syncCachesAfterLocal(profileId, titleId, next);
  job.onPaint?.(next);
  notify(titleId);
  diary.step('which_liked', 'home', next ? 'on' : 'off');

  if (!job.inFlight) drainTickJob(key, profileId, titleId, job);
  return next;
}

// Watched button for the title page, beside Save: when on, its icon is filled.
export function watchedButton(t, app, props = {}) {
  if (!source.can('watched')) return null;
  const btn = button(tr('ctx.watched'), 'check', { ...props, class: `btn-watched ${props.class ?? ''}`.trim() });
  const paint = () => {
    const on = store.isTitleWatched(t.id);
    btn.classList.toggle('is-watched-on', on);
    btn.setAttribute('aria-pressed', String(on));
  };
  btn.addEventListener('click', () => {
    toggleTitleWatched(app, t, { keepInPlace: false });
    paint();
  });
  paint();
  return btn;
}
