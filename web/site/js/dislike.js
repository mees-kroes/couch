// "Not for me" (dislike) toggle: optimistic per-profile updates, cache protection, undo notice, and clean rollback.
import { button, showNotice } from './dom.js';
import { tr } from './language.js';
import { source } from './source.js';
import { store } from './store.js';

const listeners = new Set();
const notify = (titleId) => { for (const fn of [...listeners]) fn(titleId); };

export function onDislikeChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export const isTitleDisliked = (titleId) => store.isTitleDisliked(titleId);

function redrawRowsQuietly(app) {
  const route = app?.here?.route?.name;
  if (route === 'home' || route === 'saved' || route === 'title') {
    app.keep?.();
    app.draw?.({ quiet: true });
  }
}

// Sends PUT /api/dislike/{id}?profile= {"on": true|false} optimistically.
// - keepInPlace: true on Title page (only the button fills, nothing jumps), Search (still found without mark), History, Pick (handled by caller).
// - showUndo: shows the existing bottom .notice with "Not for me" + "Undo" for a few seconds.
export async function setDislike(app, t, on, {
  keepInPlace = false,
  showUndo = false,
  onUndo = null,
  onRollback = null,
  onResult = null,
} = {}) {
  if (!source.can('dislike') || !t?.id) return { ok: false, unsupported: true };
  const profileId = store.profileId;
  const titleId = t.id;
  const next = Boolean(on);
  const prev = store.isTitleDisliked(titleId);

  store.setTitleDisliked(titleId, next);
  if (!source.isDemo && profileId) source.optimisticDislike(profileId, titleId, next);
  notify(titleId);

  const req = source.setDislike(profileId, titleId, next);
  if (!keepInPlace) redrawRowsQuietly(app);

  if (next && showUndo && app?.ui) {
    showNotice(app.ui, tr('ctx.dislike'), {
      action: {
        label: tr('ctx.undo'),
        act: () => {
          if (onUndo) onUndo();
          else setDislike(app, t, false, { keepInPlace });
        },
      },
    });
  }

  const res = await req;
  if (!res.ok) {
    if (store.profileId === profileId) {
      store.setTitleDisliked(titleId, prev);
      if (!source.isDemo && profileId) source.rollbackDislike(profileId, titleId, prev);
      notify(titleId);
      if (onRollback) onRollback();
      else if (res.unsupported || !keepInPlace) redrawRowsQuietly(app);
      if (!res.unsupported && app?.ui) showNotice(app.ui, tr('status.away'));
      onResult?.({ ok: false, unsupported: Boolean(res.unsupported), isDisliked: prev });
    }
    return res;
  }

  const finalOn = typeof res.isDisliked === 'boolean' ? res.isDisliked : next;
  if (store.profileId === profileId && store.isTitleDisliked(titleId) !== finalOn) {
    store.setTitleDisliked(titleId, finalOn);
    notify(titleId);
  }
  onResult?.({ ok: true, isDisliked: finalOn });
  return { ok: true, id: titleId, isDisliked: finalOn };
}

export function toggleTitleDislike(app, t, opts = {}) {
  const next = !store.isTitleDisliked(t.id);
  return setDislike(app, t, next, opts);
}

// Title page "Not for me" button (after Save): outline thumb-down, a filled thumb when on; nothing jumps on the page.
export function dislikeButton(t, app, props = {}) {
  if (!source.can('dislike')) return null;
  const btn = button(tr('ctx.dislike'), 'dislike', { ...props, class: `btn-dislike ${props.class ?? ''}`.trim() });
  const paint = () => {
    const on = store.isTitleDisliked(t.id);
    btn.classList.toggle('is-disliked-on', on);
    btn.setAttribute('aria-pressed', String(on));
  };
  btn.addEventListener('click', () => {
    toggleTitleDislike(app, t, {
      keepInPlace: true,
      showUndo: false,
      onRollback: () => paint(),
      onResult: (res) => {
        if (res?.unsupported) {
          app.keep?.();
          app.draw?.({ quiet: true });
          return;
        }
        paint();
      },
    });
    paint();
  });
  paint();
  return btn;
}
