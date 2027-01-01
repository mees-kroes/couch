// Unified context menu across TV, desktop and phone: one item builder, every trigger in one place.
import { openAsk } from './ask.js';
import { isTitleDisliked, toggleTitleDislike } from './dislike.js';
import { el, icon } from './dom.js';
import { keep, keepKey } from './keep.js';
import { tr } from './language.js';
import { source } from './source.js';
import { store } from './store.js';
import { forgetTitle, hasUndo, isEpisodeWatched, isTitleWatched, markWatchedUpTo, toggleEpisodeWatched, toggleSaveTitle, toggleTitleWatched, undoWatched } from './watched.js';
import { hasSeenWhy } from './why.js';

const LONG_PRESS_MS = 500;
const MOVE_CANCEL_PX = 10;
const targets = new WeakMap(); // HTMLElement -> spec

export function attachContext(node, spec) {
  if (!node || !spec) return node;
  targets.set(node, spec);
  node.setAttribute('data-ctx', '1');
  return node;
}

export function contextSpec(node) {
  const host = node?.closest?.('[data-ctx]') ?? null;
  return host ? (targets.get(host) ?? null) : null;
}

export function hasContext(node) {
  return Boolean(contextSpec(node));
}

function headingOf(spec) {
  if (spec.kind === 'channel') return spec.channel?.name ?? '';
  if (spec.kind === 'episode') return `${spec.episode?.n}. ${spec.episode?.name ?? ''}`;
  return spec.title?.name ?? '';
}

// One function that gives the lines for a thing, the same in all three views.
export function contextItems(spec, app) {
  if (!spec) return [];
  if (spec.kind === 'channel') {
    const c = spec.channel;
    if (!c) return [];
    const saved = store.isChannelSaved(c.id);
    return [
      source.can('liveTv') && { label: tr('ctx.watch'), act: () => app.go({ name: 'play', channel: c.id, line: spec.line }) },
      { label: tr(saved ? 'live.unsave' : 'live.save'), icon: saved ? 'check' : null, on: saved, act: () => app.toggleChannel(c.id) },
    ].filter(Boolean);
  }
  if (spec.kind === 'episode') {
    const { title: t, season, episode: ep } = spec;
    if (!t || !ep) return [];
    const isPhoneKeep = app.view === 'phone' && keep.enabled();
    const keepLines = isPhoneKeep ? keep.menuItems(keepKey(t.id, season, ep.n)) : [];
    if (isPhoneKeep && keep.isOffline()) {
      return [
        source.can('play') && { label: tr('play.movie'), act: () => app.ui.play(t, season, ep.n, { row: 'title', at: spec.at ?? 0 }) },
        ...keepLines,
      ].filter(Boolean);
    }
    const watched = isEpisodeWatched(t.id, season, ep.n);
    return [
      source.can('watched') && hasUndo(t.id) && { label: tr('ctx.undo'), act: () => undoWatched(app, t) },
      source.can('play') && { label: tr('play.movie'), act: () => app.ui.play(t, season, ep.n, { row: 'title', at: spec.at ?? 0 }) },
      source.can('watched') && { label: tr('ctx.watched'), icon: watched ? 'check' : null, on: watched, act: () => toggleEpisodeWatched(app, t, season, ep.n) },
      source.can('watched') && { label: tr('ctx.watchedUpTo'), act: () => markWatchedUpTo(app, t, season, ep.n) },
      ...keepLines,
    ].filter(Boolean);
  }
  const t = spec.title;
  if (!t) return [];
  const inProgress = Boolean(store.progress(t.id));
  const isPhoneKeep = app.view === 'phone' && keep.enabled();
  const keepLines = isPhoneKeep && t.kind === 'movie' ? keep.menuItems(keepKey(t.id)) : [];
  const from = spec.rowId ? { row: spec.rowId, at: spec.at ?? 0 } : null;
  if (isPhoneKeep && keep.isOffline()) {
    return [
      source.can('play') && { label: tr(inProgress ? 'play.resume' : 'play.movie'), act: () => app.ui.play(t, null, null, from) },
      t.kind === 'series' && { label: tr('episodes.label'), act: () => app.go({ name: 'title', id: t.id, at: 'episodes' }) },
      ...keepLines,
    ].filter(Boolean);
  }
  const watched = isTitleWatched(t.id);
  const saved = store.isSaved(t.id);
  const disliked = isTitleDisliked(t.id);
  const dislikeOpts = spec.dislikeOpts ?? {
    keepInPlace: spec.rowId === 'search',
    showUndo: !disliked,
  };
  return [
    spec.openFirst && { label: tr('watching.open'), act: () => app.go({ name: 'title', id: t.id }) },
    source.can('watched') && hasUndo(t.id) && { label: tr('ctx.undo'), act: () => undoWatched(app, t, spec.watchedOpts) },
    source.can('play') && { label: tr(inProgress ? 'play.resume' : 'play.movie'), act: () => app.ui.play(t, null, null, from) },
    t.kind === 'series' && { label: tr('episodes.label'), act: () => app.go({ name: 'title', id: t.id, at: 'episodes' }) },
    source.can('watched') && { label: tr('ctx.watched'), icon: watched ? 'check' : null, on: watched, act: () => toggleTitleWatched(app, t, spec.watchedOpts) },
    source.can('save') && { label: tr('save.off'), icon: saved ? 'check' : null, on: saved, act: () => toggleSaveTitle(app, t) },
    spec.removable && source.can('unwatch') && { label: tr('ctx.removeRow'), act: () => app.unwatch(t.id) },
    spec.halfway && source.can('watched') && { label: tr('ctx.forget'), act: () => (spec.onForget ? spec.onForget() : forgetTitle(app, t, spec.watchedOpts)) },
    source.can('dislike') && { label: tr('ctx.dislike'), icon: disliked ? 'check' : null, on: disliked, act: () => toggleTitleDislike(app, t, dislikeOpts) },
    ...keepLines,
    hasSeenWhy() && { label: tr('ctx.why'), act: () => app.go({ name: 'why', id: t.id }) },
  ].filter(Boolean);
}

export function openContext(view, targetNode, { point = null, spot = null } = {}) {
  const host = targetNode?.closest?.('[data-ctx]') ?? null;
  const spec = host ? targets.get(host) : null;
  if (!spec || !view?.app) return false;
  const buttons = contextItems(spec, view.app);
  if (!buttons.length) return false;
  view.stage?.rest?.();
  const isPhone = view.app.view === 'phone';
  const isTv = view.app.view === 'tv';
  const anchorSpot = isPhone || isTv ? null : (point ? { x: point.x, y: point.y } : (spot ?? host.getBoundingClientRect()));
  openAsk(view, {
    heading: isPhone || isTv ? headingOf(spec) : null,
    name: headingOf(spec),
    kind: isPhone || isTv ? 'is-list' : 'is-menu',
    at: 0,
    from: host,
    spot: anchorSpot,
    buttons,
  });
  return true;
}

// Desktop helper: registers context on `node` and wraps it with a three-dots menu button.
export function withDots(node, spec, view, { boxClass = 'card-box' } = {}) {
  attachContext(node, spec);
  const label = tr('watching.menu', { title: headingOf(spec) });
  const dots = el('button', {
    type: 'button',
    class: 'round card-dots',
    'aria-label': label,
    'aria-haspopup': 'menu',
    onclick: (event) => {
      event.stopPropagation();
      openContext(view, node, { spot: dots.getBoundingClientRect() });
    },
  }, icon('dots'));
  return el('div', { class: boxClass }, node, dots);
}

// Binds right-click (at pointer), Menu key, Shift+F10, and phone long press once on the root screen.
export function bindContext(screen, app) {
  let pressTimer = null;
  let pressStart = null;
  let isStillDown = false; // the finger that opened the menu

  const cancelPress = () => {
    clearTimeout(pressTimer);
    pressTimer = null;
    pressStart = null;
  };

  // Right mouse button anywhere on a card, episode, channel or history line. Outside those places, browser menu stays.
  screen.addEventListener('contextmenu', (event) => {
    const host = event.target?.closest?.('[data-ctx]');
    if (!host || !targets.has(host)) return;
    event.preventDefault();
    if (app.isOpening || app.ui?.loading || app.ui?.player || app.ui?.ask) return;
    const hasPoint = Number.isFinite(event.clientX) && Number.isFinite(event.clientY) && (event.clientX > 0 || event.clientY > 0);
    openContext(app.ui, host, { point: hasPoint ? { x: event.clientX, y: event.clientY } : null });
  });

  // Phone long press (500ms), cancelling on movement.
  screen.addEventListener('pointerdown', (event) => {
    isStillDown = false;
    if (app.view !== 'phone' || event.pointerType === 'mouse' || app.isOpening || app.ui?.loading || app.ui?.player || app.ui?.ask) return;
    const host = event.target?.closest?.('[data-ctx]');
    if (!host || !targets.has(host)) return;
    cancelPress();
    pressStart = { x: event.clientX ?? 0, y: event.clientY ?? 0, host };
    pressTimer = setTimeout(() => {
      const target = pressStart?.host;
      cancelPress();
      if (!target || !target.isConnected) return;
      isStillDown = openContext(app.ui, target);
    }, LONG_PRESS_MS);
  });

  screen.addEventListener('pointermove', (event) => {
    if (!pressStart) return;
    if (Math.hypot((event.clientX ?? 0) - pressStart.x, (event.clientY ?? 0) - pressStart.y) > MOVE_CANCEL_PX) cancelPress();
  });
  screen.addEventListener('pointerup', cancelPress);
  screen.addEventListener('pointercancel', cancelPress);
  screen.addEventListener('scroll', cancelPress, true);

  // Letting go is a click in some browsers. It would land on the menu that just opened, and close it again.
  screen.addEventListener('click', (event) => {
    if (!isStillDown) return;
    isStillDown = false;
    event.preventDefault();
    event.stopPropagation();
  }, true);

  // Menu key and Shift+F10 on keyboard / remote.
  addEventListener('keydown', (event) => {
    if (app.isOpening || app.ui?.loading || app.ui?.player || app.ui?.ask) return;
    const isMenuKey = event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10');
    if (!isMenuKey) return;
    const host = document.activeElement?.closest?.('[data-ctx]') ?? app.ui?.focusEl?.closest?.('[data-ctx]');
    if (!host || !targets.has(host)) return;
    event.preventDefault();
    openContext(app.ui, host, { spot: host.getBoundingClientRect() });
  });
}
