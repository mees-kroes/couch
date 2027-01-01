// History page: what Couch thinks you watched, grouped by month, with instant untick/undo and infinite load-more.
import { artOf } from './art.js';
import { attachContext, withDots } from './context.js';
import { setDislike } from './dislike.js';
import { bar, el, emptyRow, icon, watchLoad } from './dom.js';
import { tr } from './language.js';
import { formatDayMonth, formatMonthHeading, minutesLeft, toDate } from './library.js';
import { source } from './source.js';
import { store } from './store.js';
import { forgetTitle, toggleTitleWatched, undoWatched } from './watched.js';

function monthKeyOf(value) {
  const d = toDate(value);
  return d ? `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}` : 'unknown';
}

function titleOf(item) {
  return item.title ?? source.title(item.id) ?? { id: item.id, kind: item.episodes ? 'series' : 'movie', name: item.id };
}

function metaOf(item, t) {
  if (t.kind === 'series' && item.episodes > 0) return tr('episodes', { n: item.episodes });
  if (!item.isWatched && item.at > 0) {
    if (t.runtime) return minutesLeft(t.runtime * (1 - item.at));
    return tr('history.progress', { percent: Math.max(1, Math.min(99, Math.round(item.at * 100))) });
  }
  return formatDayMonth(item.watchedAt);
}

function thumbOf(t, item) {
  const art = artOf(t);
  const src = art.card;
  const img = src ? watchLoad(el('img', { class: 'art', src, alt: '', loading: 'lazy', decoding: 'async', draggable: 'false' })) : null;
  const pct = !item.isWatched && item.at > 0 ? item.at : 0;
  return el('span', { class: `history-pic${art.tall ? ' is-poster' : ''}` },
    img || el('span', { class: 'history-pic-text' }, t.name),
    pct > 0 && bar(pct));
}

// Builds the shared History view controller for TV, desktop and phone.
// onZonesChanged(zones) is called on TV whenever items are added/removed so FocusGrid stays synced.
export function createHistoryPage(view, { onZonesChanged = null, onEmpty = null } = {}) {
  const app = view.app;
  const isTv = app.view === 'tv';
  const isDesktop = app.view === 'desktop';
  const profileId = store.profileId;
  const listEl = el('div', { class: 'history-list' });
  const sentinel = el('div', { class: 'history-more', 'aria-hidden': 'true' });
  const head = el('header', { class: 'history-head' },
    el('h1', {}, tr('menu.history')),
    el('p', { class: 'history-note' }, tr('history.note')));
  const node = el('section', { class: 'history' }, head, listEl, sentinel);

  let nextCursor = null;
  let loadingMore = false;
  let active = true;
  let lastMonthKey = null;
  let lastMonthSection = null;
  let observer = null;
  const rows = []; // { item, section, wrap, mainBtn, checkBtn, zone }
  const seenIds = new Set();

  const updateEmpty = () => {
    if (rows.length) {
      listEl.querySelector('.history-empty')?.remove();
      return;
    }
    listEl.replaceChildren(el('p', { class: 'empty history-empty' }, tr('history.empty')));
    onEmpty?.();
  };

  const buildRow = (item, index) => {
    const t = titleOf(item);
    const startDisliked = source.can('dislike') && Boolean(item.isDisliked);
    const halfway = !item.isWatched && !startDisliked && item.at > 0;
    const state = {
      mode: startDisliked ? 'dislike' : 'watched',
      checked: Boolean(item.isWatched),
      disliked: startDisliked,
      dimmed: false,
      changedOnPage: false,
    };

    if (item.isWatched) store.setTitleWatched(item.id, true);
    if (startDisliked) store.setTitleDisliked(item.id, true);

    const checkBtn = el('button', {
      type: 'button',
      class: 'history-check',
      tabindex: isTv ? '-1' : null,
    });

    const mainBtn = el('button', {
      type: 'button',
      class: 'history-main',
      tabindex: isTv ? '-1' : null,
      onclick: () => app.go({ name: 'title', id: t.id }),
    },
      thumbOf(t, item),
      el('span', { class: 'history-info' },
        el('span', { class: 'history-name' }, t.name),
        el('span', { class: 'history-meta' }, metaOf(item, t))));

    let rowEl = null;
    let renderedIcon = null;

    const paintState = () => {
      const isDislikeMode = state.mode === 'dislike';
      const wantedIcon = isDislikeMode ? 'dislike' : 'check';
      if (renderedIcon !== wantedIcon) {
        renderedIcon = wantedIcon;
        checkBtn.replaceChildren(icon(wantedIcon));
      }
      checkBtn.classList.toggle('is-dislike-mode', isDislikeMode);
      checkBtn.classList.toggle('is-disliked', isDislikeMode && state.disliked);
      checkBtn.classList.toggle('is-checked', !isDislikeMode && state.checked);
      checkBtn.setAttribute('aria-label', tr(isDislikeMode ? 'ctx.dislike' : 'ctx.watched'));
      checkBtn.setAttribute('aria-pressed', String(isDislikeMode ? state.disliked : state.checked));
      rowEl?.classList.toggle('is-dimmed', state.dimmed);
    };
    paintState();

    const handleToggleCheck = () => {
      const prev = { ...state };
      if (state.mode === 'dislike') {
        const next = !state.disliked;
        state.disliked = next;
        state.dimmed = startDisliked && !next;
        paintState();
        setDislike(app, t, next, {
          keepInPlace: true,
          onRollback: () => { Object.assign(state, prev); paintState(); },
        });
        return;
      }
      if (state.changedOnPage) {
        // Pressing again puts everything back exactly via `before`.
        state.checked = Boolean(item.isWatched);
        state.dimmed = false;
        state.changedOnPage = false;
        paintState();
        undoWatched(app, t, {
          keepInPlace: true,
          onResult: (res) => {
            if (!res?.ok) { Object.assign(state, prev); paintState(); }
          },
        });
        return;
      }
      if (state.checked) {
        // Watched -> empty check, keep dimmed line until page is left.
        state.checked = false;
        state.dimmed = true;
        state.changedOnPage = true;
        paintState();
        toggleTitleWatched(app, t, {
          keepInPlace: true,
          forceAction: true,
          onResult: (res) => {
            if (!res?.ok) { Object.assign(state, prev); paintState(); }
          },
        });
      } else {
        // Halfway -> mark watched, fill check.
        state.checked = true;
        state.dimmed = false;
        state.changedOnPage = true;
        paintState();
        toggleTitleWatched(app, t, {
          keepInPlace: true,
          forceAction: true,
          onResult: (res) => {
            if (!res?.ok) { Object.assign(state, prev); paintState(); }
          },
        });
      }
    };

    checkBtn.addEventListener('click', (event) => {
      event.stopPropagation();
      handleToggleCheck();
    });

    const removeRow = () => {
      const idx = rows.findIndex((r) => r.item.id === item.id);
      if (idx < 0) return;
      const [removed] = rows.splice(idx, 1);
      const section = removed.section;
      const sibling = removed.wrap.nextSibling;
      removed.wrap.remove();
      const emptyMonth = section && !section.querySelector('.history-row');
      if (emptyMonth) section.remove();
      updateEmpty();
      onZonesChanged?.(rows.map((r) => r.zone));

      forgetTitle(app, t, {
        keepInPlace: true,
        onResult: (res) => {
          if (!res?.ok && active) {
            if (emptyMonth) listEl.prepend(section);
            if (sibling && sibling.parentNode === section) section.insertBefore(removed.wrap, sibling);
            else section?.append(removed.wrap);
            rows.splice(idx, 0, removed);
            updateEmpty();
            onZonesChanged?.(rows.map((r) => r.zone));
          }
        },
      });
    };

    const ctxSpec = {
      kind: 'title',
      title: t,
      rowId: 'history',
      at: index,
      halfway,
      onForget: removeRow,
      watchedOpts: {
        keepInPlace: true,
        onResult: (res) => {
          if (!res?.ok) return;
          state.checked = store.isTitleWatched(t.id);
          state.dimmed = Boolean(item.isWatched) && !state.checked;
          state.changedOnPage = !res.undone;
          paintState();
        },
      },
      dislikeOpts: {
        keepInPlace: true,
        onResult: (res) => {
          if (!res) return;
          state.disliked = Boolean(res.isDisliked);
          if (state.disliked) {
            state.mode = 'dislike';
            state.dimmed = false;
          } else {
            state.mode = startDisliked ? 'dislike' : 'watched';
            state.dimmed = startDisliked;
          }
          paintState();
        },
      },
    };

    const lineBody = isDesktop ? withDots(mainBtn, ctxSpec, view, { boxClass: 'history-main-box' }) : attachContext(mainBtn, ctxSpec);
    rowEl = el('div', { class: 'history-row', 'data-id': t.id }, lineBody, checkBtn);
    const zone = {
      id: `history-${item.id}`,
      els: [mainBtn, checkBtn],
      length: 2,
      grid: 'history',
      anchor: index > 0 ? rowEl : null,
      onFocus: () => {
        const at = rows.findIndex((r) => r.item.id === item.id);
        if (at >= rows.length - 4 && nextCursor) loadMore();
      },
    };
    return { item, wrap: rowEl, mainBtn, checkBtn, zone };
  };

  const appendItems = (items) => {
    for (const item of items) {
      if (!item || seenIds.has(item.id)) continue;
      seenIds.add(item.id);
      const mKey = monthKeyOf(item.watchedAt);
      if (mKey !== lastMonthKey || !lastMonthSection) {
        lastMonthKey = mKey;
        const heading = formatMonthHeading(item.watchedAt);
        lastMonthSection = el('section', { class: 'history-month', 'data-month': mKey },
          heading && el('h2', {}, heading));
        listEl.append(lastMonthSection);
      }
      const rec = buildRow(item, rows.length);
      rec.section = lastMonthSection;
      lastMonthSection.append(rec.wrap);
      rows.push(rec);
    }
    updateEmpty();
    onZonesChanged?.(rows.map((r) => r.zone));
  };

  const renderFull = (data) => {
    rows.length = 0;
    seenIds.clear();
    lastMonthKey = null;
    lastMonthSection = null;
    listEl.replaceChildren();
    nextCursor = data.next ?? null;
    appendItems(data.items ?? []);
  };

  const loadMore = async () => {
    if (!active || loadingMore || !nextCursor || source.isDemo) return;
    loadingMore = true;
    const cursor = nextCursor;
    const res = await source.history(profileId, { from: cursor });
    loadingMore = false;
    if (!active || !res.ok) return;
    nextCursor = res.data.next ?? null;
    appendItems(res.data.items ?? []);
  };

  const start = async () => {
    if (!profileId || !source.can('history')) {
      renderFull({ items: [], next: null });
      return;
    }
    const cached = source.cachedHistory(profileId);
    if (cached) {
      renderFull(cached);
    } else if (!source.isDemo) {
      listEl.replaceChildren(emptyRow(3));
    }
    if (!source.isDemo) {
      const res = await source.history(profileId);
      if (!active) return;
      if (res.unsupported) {
        renderFull({ items: [], next: null });
        app.draw?.();
        return;
      }
      if (res.ok) renderFull(res.data);
      else if (!cached) renderFull({ items: [], next: null });
    }
    if (!isTv && typeof IntersectionObserver !== 'undefined') {
      observer = new IntersectionObserver((hits) => {
        if (hits.some((h) => h.isIntersecting)) loadMore();
      }, { rootMargin: '400px' });
      observer.observe(sentinel);
    }
  };

  start();

  return {
    node,
    rows,
    loadMore,
    stop() {
      active = false;
      observer?.disconnect();
      observer = null;
    },
  };
}
