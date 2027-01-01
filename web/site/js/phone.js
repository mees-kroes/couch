// The phone view: touch, one thumb, bottom navigation. A tap opens the title page. There is no takeover.
import { about } from './about.js';
import { artOf } from './art.js';
import { backAsk, closeAsk } from './ask.js';
import { turnScreen } from './bridge.js';
import { codeForm } from './connect.js';
import { attachContext, openContext } from './context.js';
import { dislikeButton, setDislike } from './dislike.js';
import { bar, button, card, downloadButton, el, emptyCard, emptyRow, icon, kindsLine, lengthLine, logo, lookAgain, paintCardTick, paintTrailer, playButton, saveButton, trailerButton, watchLoad } from './dom.js';
import { roundFace } from './face.js';
import { facePicker } from './face-pick.js';
import { createHistoryPage } from './history.js';
import { details, glance } from './info.js';
import { isUnreleased, keep } from './keep.js';
import { tr } from './language.js';
import { duration, nextEpisodePlace, playRoute, title } from './library.js';
import { PhoneLiveView, livePhoneRow } from './live-view.js';
import { closeLoading, play } from './loading.js';
import { mePage } from './me.js';
import { Glider, enterPage, swapPage } from './motion.js';
import { phoneItems } from './nav.js';
import { opening } from './opening.js';
import { Picks } from './pick.js';
import { Player } from './player.js';
import { searchMenu } from './search.js';
import { shownTracker } from './shown.js';
import { source } from './source.js';
import { store } from './store.js';
import { Trailer } from './trailer.js';
import { episodeCheck, isEpisodeWatched, toggleElsewhereTick, watchedButton } from './watched.js';
import { buildWhyPage } from './why.js';

const LOGO = { maxW: 270, maxH: 96, area: 17000 };
const ROWS_AHEAD = 3;
const INITIAL_ROWS = 6;
const NOT_READY_MS = 10000;
const TITLE_NOT_READY_MAX = 3;
const FIRST_MORE_MS = 30000;
const SIMILAR_POLL_MS = 3000;
const SIMILAR_POLL_MAX = 10;
const FOCUS_KEYS = new Set(['Tab', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight']);

function offsetInScroller(scroller, target) {
  const sRect = scroller.getBoundingClientRect?.();
  const tRect = target.getBoundingClientRect?.();
  if (sRect && tRect && (sRect.height > 0 || tRect.height > 0 || tRect.top !== 0 || sRect.top !== 0)) {
    return tRect.top - sRect.top + (scroller.scrollTop || 0);
  }
  let y = 0;
  for (let n = target; n && n !== scroller; n = n.parentNode) y += n.offsetTop || 0;
  return y;
}

const rowSig = (row) => `${row.id}|${row.name}|${row.watching ? 1 : 0}|${row.elsewhere ? 1 : 0}|${row.items.map((t) => {
  const c = t.chart ? `${t.chart.list}/${t.chart.country ?? ''}/${t.chart.rank ?? ''}` : '';
  return `${t.id}:${t.card ?? ''}:${t.logo ?? ''}:${c}`;
}).join(',')}`;

export class PhoneView {
  constructor(root, app) {
    this.app = app;
    this.el = el('div', { class: 'phone' });
    root.replaceChildren(this.el);
    this.glider = new Glider();
    this.gen = 0;
    // On a phone, visible focus rings only appear once a real keyboard navigates.
    this.onKey = (event) => { if (FOCUS_KEYS.has(event.key)) this.el.classList.add('is-keys'); };
    this.onPointer = () => { this.el.classList.remove('is-keys'); };
    addEventListener('keydown', this.onKey, true);
    this.el.addEventListener('pointerdown', this.onPointer, true);
  }

  clearTimers() {
    for (const key of ['retryTimer', 'moreRowsTimer', 'similarTimer', 'liveRefreshTimer']) {
      clearTimeout(this[key]);
      this[key] = null;
    }
    clearInterval(this.liveClockTimer);
    this.liveClockTimer = null;
  }

  reset() {
    this.gen += 1;
    this.clearTimers();
    shownTracker.stopObserving();
    this.historyCtrl?.stop?.();
    this.historyCtrl = null;
    this.whyCtrl?.stop?.();
    this.whyCtrl = null;
    this.code?.stop?.();
    this.stopSearch?.();
    this.stopSearch = null;
    this.searchSnap = null;
    this.cancelDownload?.();
    this.cancelDownload = null;
    this.stopEpisodesCancel?.();
    this.unsubKeep?.();
    this.unsubKeep = null;
    this.keepDirty = false;
    this.keepDoneSig = null;
    this.titleOfflineFallback = false;
    this.savedData = null;
    this.wantEpisodes = false;
    this.autoScrolling = false;
    closeLoading(this, { force: true });
    closeAsk(this, { immediate: true });
    this.glider.clear();
    this.trailer?.stop();
    this.watcher?.disconnect();
    this.player?.destroy();
    this.liveView?.destroy();
    this.liveView = null;
    this.life?.stop();
    this.life = null;
    this.unsearch = this.code = null;
    this.player = this.trailer = this.titleId = this.scroller = this.route = this.season = null;
    this.waiting = false;
    this.homeSig = null;
    this.homeRows = null;
    this.homeRendered = 0;
    this.endNode = null;
    this.rowRecords = new Map();
    this.frozenElsewhere = null;
    this.el.replaceChildren();
    keep.prune();
  }

  refreshQuiet() {
    if (!this.route || source.isDemo) return;
    const { name } = this.route;
    const pid = store.profileId;
    if (name === 'home') this.renewHome(pid, null, this.gen);
    else if (name === 'saved') this.renewSaved(pid, this.gen);
    else if (name === 'pick') this.renewPick(pid, this.gen);
    else if (name === 'title') this.renewTitle(pid, this.route.id, this.season, null, this.gen);
    else if (name === 'live') this.liveView?.refresh();
  }

  opening() {
    this.reset();
    const { node, life, first } = opening(this.app);
    this.life = life;
    this.el.append(node);
    if (first) life.wake(first);
  }

  // The household code.
  connecting() {
    this.reset();
    this.code = codeForm(this.app);
    this.el.append(this.code.node);
  }

  mark(node) { node?.focus?.({ preventScroll: true }); }

  toTop() { this.scroller?.scrollTo?.(0, 0); }

  show(route, snap, { quiet = false } = {}) {
    turnScreen(route.name === 'play');
    if (!quiet && route.name !== 'search') swapPage(this.el);
    this.reset();
    this.route = route;
    this[`${route.name}Screen`](route, snap);
    if (route.name !== 'search' && route.name !== 'live') this.scrollBack(snap);
    if (!quiet) enterPage(this.scroller);
    if (snap?.setting) this.mark(this.el.querySelectorAll('.setting')[snap.setting - 1]);
  }

  scrollBack(snap) {
    if (snap?.scroll) this.scroller?.scrollTo(0, snap.scroll);
    this.el.querySelectorAll('.track').forEach((track, i) => {
      const rowId = track.closest?.('.row')?.dataset?.row ?? null;
      const byRow = rowId && snap?.trackByRow && Object.prototype.hasOwnProperty.call(snap.trackByRow, rowId) ? snap.trackByRow[rowId] : null;
      track.scrollLeft = byRow ?? snap?.tracks?.[i] ?? 0;
    });
  }

  snapshot() {
    const trackByRow = {};
    this.el.querySelectorAll('.track').forEach((track) => {
      const rid = track.closest?.('.row')?.dataset?.row;
      if (rid) trackByRow[rid] = track.scrollLeft;
    });
    return {
      player: this.player?.snapshot(),
      scroll: this.scroller?.scrollTop ?? 0,
      tracks: [...this.el.querySelectorAll('.track')].map((track) => track.scrollLeft),
      trackByRow,
      rows: this.el.querySelectorAll('.row').length,
      slide: this.slide,
      setting: [...this.el.querySelectorAll('.setting')].indexOf(document.activeElement) + 1,
      season: this.season,
      live: this.liveView?.snapshot() ?? null,
      query: store.query,
      genre: store.genre,
      search: this.searchSnap?.() ?? null,
      pick: store.me.pick,
      title: this.titleId,
    };
  }

  page(name, ...children) {
    this.scroller = el('main', { class: `phone-page phone-${name}` }, ...children);
    if (keep.isOfflineShown()) this.el.append(this.scroller);
    else this.el.append(this.scroller, this.tabs());
  }

  // The bar at the bottom stands still: always the same buttons, and the current page is lit up.
  tabs() {
    const me = store.me.profile;
    const here = this.app.section === 'history' ? 'me' : this.app.section; // History is on the person's own page here
    return el('nav', { class: 'tabs', 'aria-label': tr('menu.label') }, phoneItems(this.app.section, source.capabilities).map(({ id }) => {
      const current = id === here;
      return el('button', {
        type: 'button',
        class: `tab${id === 'me' ? ' tab-me' : ''}${current ? ' is-current' : ''}`,
        'aria-current': current ? 'page' : null,
        onclick: () => this.app.open(id),
      }, id === 'me' ? roundFace(me.animal, me.colour) : icon(id), el('span', {}, id === 'me' ? me.name : tr(`menu.${id}`)));
    }));
  }

  open(t) { this.app.go({ name: 'title', id: t.id }); }

  play(t, s, e, from = null) {
    if (!source.can('play')) return;
    let progress = store.progress(t.id);
    if (keep.isOffline() && t.kind === 'series' && s == null) {
      if (progress?.s && !keep.playable({ id: t.id, s: progress.s, e: progress.e })) {
        progress = null;
      }
      if (!progress) {
        const first = keep.firstKeptEpisode(t.id);
        if (first) { s = first.s; e = first.e; }
      }
    }
    const route = playRoute(t, progress, s, e);
    play(this, from ? { ...route, from } : route);
  }

  tickCard(row, t, node) {
    if (!this.frozenElsewhere && row) {
      const idx = this.homeRows?.findIndex((r) => r.elsewhere || r.id === row.id) ?? -1;
      this.frozenElsewhere = { id: row.id, row, index: idx >= 0 ? idx : 0 };
    }
    const profileId = store.profileId;
    const gen = this.gen;
    toggleElsewhereTick(this.app, t, {
      onPaint: (on) => paintCardTick(node, on),
      onSettled: () => {
        if (gen === this.gen && this.route?.name === 'home' && !source.isDemo) {
          this.renewHome(profileId, null, gen);
        }
      },
    });
  }

  syncTickCards() {
    for (const node of this.el.querySelectorAll('.card.is-tick')) {
      paintCardTick(node, store.isTitleWatched(node.dataset.id));
    }
  }

  mergeFrozenElsewhere(rows) {
    if (!this.frozenElsewhere) return rows;
    const { id, row, index } = this.frozenElsewhere;
    const list = [...rows];
    const existingIdx = list.findIndex((r) => r.elsewhere || r.id === id);
    if (existingIdx >= 0) list[existingIdx] = row;
    else list.splice(Math.min(index, list.length), 0, row);
    return list;
  }

  card(t, { rowId = null, at = 0, removable = false, soon = false, watching = false, elsewhere = false, row = null, ...options } = {}) {
    const node = card(t, {
      ...options,
      watching,
      soon,
      tick: elsewhere,
      ticked: elsewhere && store.isTitleWatched(t.id),
      'data-shown-id': rowId ? t.id : null,
      'data-shown-row': rowId,
      'data-shown-at': rowId ? String(at) : null,
      onclick: () => (elsewhere ? this.tickCard(row, t, node) : this.open(t)),
    });
    return attachContext(node, { kind: 'title', title: t, rowId, at, removable: Boolean(removable || watching), openFirst: elsewhere });
  }

  row(row) {
    const rowId = row.key || row.id;
    return el('section', { class: 'row', 'data-row': row.id }, el('h2', {}, row.name),
      el('div', { class: 'track' }, row.items.map((t, i) => this.card(t, {
        rowId,
        at: i,
        watching: row.watching,
        removable: row.removable,
        soon: row.soon,
        elsewhere: row.elsewhere,
        row,
      }))));
  }

  // Home --------------------------------------------------------------------

  homeScreen(route, snap) {
    const profileId = store.profileId;
    const cached = source.cachedHome(profileId);
    if (cached && cached.rows.length) {
      if (!source.isDemo) store.syncHomeProgress(profileId, cached);
      this.renderHome(cached, snap);
    } else {
      this.waiting = true;
      this.page('home', el('div', { class: 'hero-empty', 'aria-hidden': 'true' }), emptyRow(3), emptyRow(3));
    }
    if (!source.isDemo) this.renewHome(profileId, snap, this.gen);
  }

  pickHomeButton() {
    return el('button', { type: 'button', class: 'round phone-pick-top', 'aria-label': tr('menu.pick'), onclick: () => this.app.open('pick') }, icon('pick'));
  }

  growHome(count = ROWS_AHEAD, { observeShown = true } = {}) {
    if (!this.homeRows || !this.endNode) return;
    const end = Math.min(this.homeRows.length, this.homeRendered + count);
    while (this.homeRendered < end) {
      const r = this.homeRows[this.homeRendered++];
      const section = this.row(r);
      this.rowRecords.set(r.id, { section, sig: rowSig(r) });
      this.scroller.append(section);
    }
    this.scroller.append(this.endNode);
    if (this.homeRendered >= this.homeRows.length) {
      this.watcher?.disconnect();
      if (!this.endNode.children.length) this.endNode.append(el('p', {}, tr('row.end')));
    } else lookAgain(this.watcher, this.endNode);
    if (observeShown) shownTracker.observeCards(this.scroller, store.profileId);
  }

  renderHome(data, snap) {
    this.waiting = false;
    const allRows = source.isDemo && data.firstRows ? data.firstRows : data.rows;
    const [first, ...others] = allRows;
    const pickHero = data.hero?.from === 'pick' ? data.hero.title : null;
    const watching = !pickHero && Boolean(first?.watching);
    let slides;
    if (pickHero) {
      const rest = (data.featured ?? []).filter((t) => t.id !== pickHero.id);
      slides = [pickHero, ...rest];
    } else if (watching) {
      const heroId = data.hero?.from === 'continue' ? data.hero.id : null;
      slides = heroId ? [first.items.find((t) => t.id === heroId), ...first.items.filter((t) => t.id !== heroId)].filter(Boolean) : first.items;
    } else {
      slides = data.featured?.length ? data.featured : (first ? first.items.slice(0, 5) : []);
    }
    this.titleId = slides[0]?.id ?? null;
    this.homeSig = `${slides.map((t) => t.id).join(',')}|${data.rows.map(rowSig).join(';')}`;

    if (source.isDemo && data.deeperRows) {
      this.page('home',
        this.pickHomeButton(),
        slides.length ? this.hero(slides, watching, snap?.slide ?? 0) : null,
        (watching ? others : allRows).map((row) => this.row(row)));
      const more = [...data.deeperRows];
      const end = el('div', { class: 'row-end' });
      const grow = () => {
        more.splice(0, ROWS_AHEAD).forEach((row) => this.scroller.append(this.row(row)));
        this.scroller.append(end);
        if (more.length) { lookAgain(this.watcher, end); return; }
        this.watcher.disconnect();
        end.append(el('p', {}, tr('row.end')));
      };
      this.watcher = new IntersectionObserver((hits) => { if (hits.some((h) => h.isIntersecting)) grow(); }, { root: this.scroller, rootMargin: '500px' });
      grow();
      while (more.length && this.el.querySelectorAll('.row').length < (snap?.rows ?? 0)) grow();
      return;
    }

    const visibleRows = watching ? others : allRows;
    this.rowRecords = new Map();
    this.homeRows = visibleRows;
    this.homeRendered = 0;
    this.heroEl = slides.length ? this.hero(slides, watching, snap?.slide ?? 0) : null;
    this.heroSig = slides.map((t) => t.id).join(',');
    this.page('home', this.pickHomeButton(), this.heroEl);
    this.endNode = el('div', { class: 'row-end' });
    this.watcher = new IntersectionObserver((hits) => { if (hits.some((h) => h.isIntersecting)) this.growHome(); }, { root: this.scroller, rootMargin: '500px' });
    this.growHome(INITIAL_ROWS, { observeShown: false });
    while (this.homeRendered < this.homeRows.length && this.homeRendered < (snap?.rows ?? 0)) {
      this.growHome(ROWS_AHEAD, { observeShown: false });
    }
    shownTracker.observeCards(this.scroller, store.profileId);
    this.app.onHomeReady?.(store.profileId, data);
  }

  async renewHome(profileId, snap, gen, { afterNotReady = false } = {}) {
    const res = await source.home(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewHome(profileId, snap, gen, { afterNotReady: true }), NOT_READY_MS);
      return;
    }
    if (!res.ok || !res.data.rows.length) return;
    store.syncHomeProgress(profileId, res.data);
    const mergedRows = this.mergeFrozenElsewhere(res.data.rows);
    const mergedData = { ...res.data, rows: mergedRows };
    if (this.waiting) {
      this.el.replaceChildren();
      this.renderHome(mergedData, snap);
      if (afterNotReady) this.moreRowsTimer = setTimeout(() => this.renewHome(profileId, null, gen), FIRST_MORE_MS);
      return;
    }
    const [first, ...others] = mergedRows;
    const pickHero = mergedData.hero?.from === 'pick' ? mergedData.hero.title : null;
    const watching = !pickHero && Boolean(first?.watching);
    const slides = pickHero
      ? [pickHero, ...(mergedData.featured ?? []).filter((t) => t.id !== pickHero.id)]
      : watching ? first.items : (mergedData.featured?.length ? mergedData.featured : first.items.slice(0, 5));
    const nextHeroSig = slides.map((t) => t.id).join(',');
    const visibleRows = watching ? others : mergedRows;
    const wantRendered = Math.min(visibleRows.length, Math.max(this.homeRendered || INITIAL_ROWS, INITIAL_ROWS));
    const renderedNext = visibleRows.slice(0, wantRendered);
    const nextSigs = renderedNext.map(rowSig);
    const oldIds = [...this.rowRecords.keys()];
    if (this.heroSig === nextHeroSig && oldIds.length === renderedNext.length
      && oldIds.every((id, i) => id === renderedNext[i].id && this.rowRecords.get(id)?.sig === nextSigs[i])) {
      this.homeRows = visibleRows;
      this.syncTickCards();
      this.app.onHomeReady?.(profileId, mergedData);
      return;
    }

    const scrollTop = this.scroller?.scrollTop ?? 0;
    const savedSlide = this.slide ?? 0;
    const trackScrolls = new Map([...this.rowRecords].map(([id, { section }]) => [id, section.querySelector('.track')?.scrollLeft ?? 0]));
    const oldRecords = new Map(this.rowRecords);
    this.rowRecords.clear();
    if (this.heroSig !== nextHeroSig) {
      this.heroEl = slides.length ? this.hero(slides, watching, savedSlide) : null;
      this.heroSig = nextHeroSig;
    }
    const nodes = [this.scroller.querySelector('.phone-pick-top') || this.pickHomeButton()];
    if (this.heroEl) nodes.push(this.heroEl);
    renderedNext.forEach((row, i) => {
      const prev = oldRecords.get(row.id);
      if (prev && prev.sig === nextSigs[i]) {
        this.rowRecords.set(row.id, prev);
        nodes.push(prev.section);
      } else {
        const section = this.row(row);
        this.rowRecords.set(row.id, { section, sig: nextSigs[i] });
        const track = section.querySelector('.track');
        if (track && trackScrolls.has(row.id)) track.scrollLeft = trackScrolls.get(row.id);
        nodes.push(section);
      }
    });
    this.homeRows = visibleRows;
    this.homeRendered = renderedNext.length;
    if (this.endNode) {
      this.watcher?.disconnect();
      if (this.homeRendered >= this.homeRows.length) {
        if (!this.endNode.children.length) this.endNode.append(el('p', {}, tr('row.end')));
      } else {
        this.endNode.replaceChildren();
        this.watcher?.observe(this.endNode);
      }
      nodes.push(this.endNode);
    }
    this.scroller.replaceChildren(...nodes);
    this.scroller.scrollTo(0, scrollTop);
    this.syncTickCards();
    shownTracker.observeCards(this.scroller, store.profileId);
    this.app.onHomeReady?.(profileId, mergedData);
    if (afterNotReady) this.moreRowsTimer = setTimeout(() => this.renewHome(profileId, null, gen), FIRST_MORE_MS);
  }

  // The phone's own hero: one large picture to swipe. Continue watching lives here, so it is not repeated as a row.
  hero(slides, watching, start) {
    const canPlay = source.can('play');
    const dots = slides.map(() => el('i'));
    const track = el('div', { class: 'hero-track' }, slides.map((t, i) => {
      const p = watching && store.progress(t.id);
      const artSrc = artOf(t).small;
      const from = { row: watching ? 'continue' : 'hero', at: i };
      return attachContext(el('article', { class: 'slide' },
        el('button', { type: 'button', class: 'slide-open', 'aria-label': t.name, onclick: () => (watching && canPlay ? this.play(t, null, null, from) : this.open(t)) },
          artSrc && el('img', { class: 'slide-art', src: artSrc, alt: '', loading: i ? 'lazy' : null, decoding: 'async' }),
          el('span', { class: 'slide-shade' })),
        el('div', { class: 'slide-text' },
          logo(t, LOGO),
          lengthLine(t, { rated: !store.progress(t.id) }), kindsLine(t),
          p && !p.isNew && p.at > 0 && bar(p.at),
          canPlay && playButton(t, { onclick: () => this.play(t, null, null, from) }))), { kind: 'title', title: t, rowId: from.row, at: i, removable: watching });
    }));
    const paint = () => {
      this.slide = Math.round(track.scrollLeft / (track.clientWidth || 1));
      if (slides[this.slide]) this.titleId = slides[this.slide].id;
      dots.forEach((d, i) => d.classList.toggle('is-on', i === this.slide));
    };
    track.addEventListener('scroll', paint, { passive: true });
    requestAnimationFrame(() => { track.scrollLeft = start * track.clientWidth; paint(); });
    return el('section', { class: 'hero' }, el('h1', { class: 'hero-name' }, tr(watching ? 'row.continue' : 'row.featured')), track,
      el('div', { class: 'stage-dots', 'aria-hidden': 'true' }, dots));
  }

  // Other pages -------------------------------------------------------------

  keptRow() {
    if (!keep.enabled()) return null;
    const built = keep.keptRowData(store.profileId);
    if (!built) return null;
    return el('section', { class: 'row keep-row', 'data-row': 'kept' },
      el('h2', {}, tr('keep.row')),
      built.summary && el('p', { class: 'keep-summary' }, built.summary),
      el('div', { class: 'track' }, built.items.map((t, i) => this.card(t, { rowId: 'kept', at: i }))));
  }

  keepDoneSigOf() {
    if (this.route?.name === 'saved') return keep.doneSig(store.profileId);
    if (this.route?.name === 'title') return keep.doneSig(store.profileId, this.route.id);
    return null;
  }

  watchKeep() {
    this.unsubKeep?.();
    this.unsubKeep = null;
    this.keepDirty = false;
    if (!keep.enabled()) return;
    this.unsubKeep = keep.onChange(() => this.syncKeep());
  }

  flushKeep() {
    if (!this.keepDirty || this.ask) return;
    this.keepDirty = false;
    this.syncKeep();
  }

  syncKeep() {
    if (!this.route) return;
    const nextSig = this.keepDoneSigOf();
    if (nextSig === this.keepDoneSig) return;
    if (this.ask) {
      this.keepDirty = true;
      return;
    }
    this.keepDoneSig = nextSig;
    this.keepDirty = false;
    if (this.route.name === 'saved') {
      this.patchKeptRow();
    } else if (this.route.name === 'title' && (keep.isOfflineShown() || this.titleOfflineFallback)) {
      this.patchOfflineTitle();
    }
  }

  patchKeptRow() {
    if (!this.scroller) return;
    const oldRow = this.scroller.querySelector('.keep-row');
    const oldTrackLeft = oldRow?.querySelector('.track')?.scrollLeft ?? 0;
    const newRow = this.keptRow();
    const empty = this.scroller.querySelector('.empty');
    if (oldRow && newRow) {
      oldRow.replaceWith(newRow);
      const track = newRow.querySelector('.track');
      if (track) track.scrollLeft = oldTrackLeft;
    } else if (newRow) {
      if (empty) empty.replaceWith(newRow);
      else this.scroller.querySelector('h1')?.after(newRow);
    } else if (oldRow) {
      if (keep.isOfflineShown()) {
        oldRow.replaceWith(el('p', { class: 'empty' }, tr('keep.empty')));
      } else {
        oldRow.remove();
        if (!this.waiting && !(this.savedData?.rows?.length) && !this.scroller.querySelector('.empty')) {
          this.scroller.querySelector('h1')?.after(el('p', { class: 'empty' }, tr('saved.empty')));
        }
      }
    }
    if (!keep.isOfflineShown()) shownTracker.observeCards(this.scroller, store.profileId);
  }

  patchOfflineTitle() {
    if (!this.scroller || !this.route?.id) return;
    const isOffline = keep.isOfflineShown();
    const detail = keep.offlineTitleDetail(this.route.id);
    if (!detail) {
      if (isOffline) { this.app.back(); return; }
      this.scroller.querySelector('.season')?.remove();
      keep.prune();
      return;
    }
    if (detail.title.kind !== 'series') return;
    const scrollTop = this.scroller.scrollTop ?? 0;
    const t = detail.title;
    const rawProgress = store.progress(t.id);
    const progress = isOffline && rawProgress?.s && !keep.playable({ id: t.id, s: rawProgress.s, e: rawProgress.e })
      ? null
      : rawProgress;
    const oldPlay = this.scroller.querySelector('.title-text')?.querySelector('.btn-main');
    if (oldPlay && source.can('play')) {
      oldPlay.replaceWith(playButton(t, { named: true, progress, onclick: () => this.play(t, null, null, { row: 'title', at: 0 }) }));
    }
    const keepSnap = this.season != null ? { season: this.season } : null;
    const newSeason = this.episodes(t, detail, progress, keepSnap, { offline: isOffline });
    const oldSeason = this.scroller.querySelector('.season');
    if (oldSeason) oldSeason.replaceWith(newSeason);
    else this.scroller.querySelector('.title-text')?.after(newSeason);
    keep.prune();
    this.scroller.scrollTo(0, scrollTop);
  }

  renderOfflineSaved() {
    this.waiting = false;
    this.keepDoneSig = this.keepDoneSigOf();
    const keptSection = this.keptRow();
    this.page('me',
      el('p', { class: 'keep-offline', role: 'status' }, tr('keep.offline')),
      el('h1', {}, tr('menu.saved')),
      keptSection ?? el('p', { class: 'empty' }, tr('keep.empty')));
  }

  savedScreen() {
    this.watchKeep();
    if (keep.isOffline()) {
      this.renderOfflineSaved();
      return;
    }
    const profileId = store.profileId;
    const cached = source.cachedSaved(profileId);
    if (cached) {
      this.renderSaved(cached);
    } else {
      this.waiting = true;
      this.keepDoneSig = this.keepDoneSigOf();
      this.page('me', el('h1', {}, tr('menu.saved')), this.keptRow(), emptyRow(3));
    }
    if (!source.isDemo) this.renewSaved(profileId, this.gen);
  }

  renderSaved(data) {
    this.waiting = false;
    this.savedData = data;
    this.keepDoneSig = this.keepDoneSigOf();
    const rows = data.rows ?? [];
    const keptSection = this.keptRow();
    if (rows.some((r) => r.key?.startsWith('list_'))) {
      this.page('me', el('h1', {}, tr('menu.saved')), keptSection, ...rows.map((row) => this.row(row)));
      shownTracker.observeCards(this.scroller, store.profileId);
      return;
    }
    const [first, ...rest] = rows;
    this.page('me',
      el('h1', {}, tr('menu.saved')),
      keptSection,
      first
        ? el('div', { class: 'wall' }, first.items.map((t, i) => this.card(t, { rowId: first.key || first.id || 'saved', at: i })))
        : (!keptSection && el('p', { class: 'empty' }, tr('saved.empty'))),
      ...rest.map((row) => this.row(row)));
    shownTracker.observeCards(this.scroller, store.profileId);
  }

  async renewSaved(profileId, gen) {
    const res = await source.saved(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewSaved(profileId, gen), NOT_READY_MS);
      return;
    }
    if (!res.ok) return;
    const nextSig = (res.data.rows ?? []).map(rowSig).join(';');
    if (!this.waiting && this.savedSig === nextSig) return;
    this.savedSig = nextSig;
    const scrollTop = this.scroller?.scrollTop ?? 0;
    this.el.replaceChildren();
    this.renderSaved(res.data);
    this.scroller?.scrollTo(0, scrollTop);
  }

  // One title, large, and nothing to choose from.
  pickScreen() {
    const profileId = store.profileId;
    const cached = source.cachedPick(profileId);
    if (cached) {
      this.renderPick(cached.picks);
    } else {
      this.waiting = true;
      this.page('pick', el('div', { class: 'pick' }));
    }
    if (!source.isDemo) this.renewPick(profileId, this.gen);
  }

  renderPick(items) {
    this.waiting = false;
    this.picks = new Picks(this.app.here.snap?.pick, items);
    this.el.replaceChildren();
    if (!this.picks.title) {
      this.page('pick', el('p', { class: 'empty' }, tr('pick.empty')));
      return;
    }
    const picks = this.picks;
    const canPlay = source.can('play');
    const canDislike = source.can('dislike');
    const place = el('div', { class: 'pick' });
    const fill = () => {
      const t = picks.title;
      if (!t) {
        this.titleId = null;
        place.replaceChildren(el('p', { class: 'empty' }, tr('pick.empty')));
        return;
      }
      this.titleId = t.id;
      const artSrc = t.fromService ? artOf(t).small : artOf(t).large;
      const otherBtn = button(tr('pick.other'), 'next', { class: 'pick-other', onclick: () => { picks.turn(1); fill(); } });
      const dislikeBtn = canDislike ? button(tr('ctx.dislike'), 'dislike', {
        class: 'pick-dislike',
        onclick: () => {
          const cur = picks.title;
          if (!cur) return;
          const removed = picks.remove(cur.id);
          fill();
          setDislike(this.app, cur, true, {
            keepInPlace: true,
            showUndo: true,
            onUndo: () => {
              setDislike(this.app, cur, false, { keepInPlace: true });
              if (this.picks === picks && removed) {
                picks.restore(removed.title, removed.at);
                fill();
              }
            },
            onRollback: () => {
              if (this.picks === picks && removed) {
                picks.restore(removed.title, removed.at);
                fill();
              }
            },
          });
        },
      }) : null;
      place.replaceChildren(
        el('div', { class: 'pick-picture' }, artSrc && el('img', { class: 'slide-art', src: artSrc, alt: '', decoding: 'async' }), el('span', { class: 'slide-shade' })),
        el('div', { class: 'pick-text' }, logo(t, LOGO), lengthLine(t, { rated: !store.progress(t.id) }), kindsLine(t), glance(t),
          canPlay ? playButton(t, { onclick: () => this.play(t, null, null, { row: 'pick', at: 0 }) }) : button(tr('watching.open'), null, { class: 'btn-main', onclick: () => this.open(t) }),
          dislikeBtn ? el('div', { class: 'pick-row' }, otherBtn, dislikeBtn) : otherBtn));
    };
    fill();
    this.page('pick', place);
  }

  async renewPick(profileId, gen) {
    const res = await source.pick(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewPick(profileId, gen), NOT_READY_MS);
      return;
    }
    if (!res.ok) return;
    if (this.waiting || !this.picks?.title) this.renderPick(res.data.picks);
    else this.picks.merge(res.data.picks);
  }

  // The page of whoever is watching, with their settings on it.
  settingsScreen() {
    const { node, life } = mePage(this.app);
    this.life = life;
    this.page('person', node);
    this.el.prepend(this.top());
    if (!source.isDemo) this.renewSettings(store.profileId, this.gen);
  }

  async renewSettings(profileId, gen) {
    const [, settingsRes] = await Promise.all([
      source.cachedLanguages() ? null : source.languages(),
      source.settings(profileId),
    ]);
    if (gen !== this.gen || !settingsRes?.ok) return;
    const person = store.person(profileId);
    if (!person) return;
    const before = JSON.stringify([person.options, person.profile.face]);
    person.options = settingsRes.data.options;
    if (settingsRes.data.face) {
      person.profile.face = settingsRes.data.face;
      person.profile.animal = settingsRes.data.face.animal;
      person.profile.colour = settingsRes.data.face.colour;
    }
    if (!this.ask && JSON.stringify([person.options, person.profile.face]) !== before) {
      this.life?.stop();
      const { node, life } = mePage(this.app);
      this.life = life;
      this.scroller.replaceChildren(node);
    }
  }

  // Profile picture editor — large moving face above, 22 animals in a grid, 8 colours below.
  faceScreen() {
    const editor = facePicker(this.app);
    this.life = editor.life;
    this.page('person', editor.node);
    this.el.prepend(this.top());
  }

  makeChannelRow(c, now) {
    const row = livePhoneRow(c, now, {
      onPlay: (ch) => this.app.go({ name: 'play', channel: ch.id }),
      onMenu: () => openContext(this, main),
    });
    const main = row.classList.contains('channel-row') ? row : row.querySelector('.channel-row');
    attachContext(main, { kind: 'channel', channel: c });
    return row;
  }

  // The main page stays dimly in view under the search menu. Results cover it, one layer deeper.
  searchScreen(route, snap) {
    const main = this.app.stack[0];
    const mainSnap = this.app.snapOf(main);
    const cached = source.cachedHome(store.profileId);
    let under = null;
    if (cached && cached.rows.length) {
      this.renderHome(cached, mainSnap);
      this.watcher?.disconnect();
      under = this.scroller;
    }
    const { node, clear, stop, snapshot } = searchMenu(snap, (t) => this.open(t), (row) => this.row(row), {
      onChannel: (c) => this.app.go({ name: 'play', channel: c.id }),
      channelItem: (c, now) => this.makeChannelRow(c, now),
      titleItem: (t, i) => this.card(t, { rowId: 'search', at: i }),
      channelListClass: 'live-rows',
      maxGenres: 8,
      voice: true,
    });
    this.el.replaceChildren(el('div', { class: 'layers' }, under && el('div', { class: 'below', inert: true, 'aria-hidden': 'true' }, under), node), this.tabs());
    if (under) this.scrollBack(mainSnap);
    this.unsearch = clear;
    this.stopSearch = stop;
    this.searchSnap = snapshot;
    this.scroller = node;
    node.scrollTop = snap?.scroll ?? 0;
  }

  liveScreen(route, snap) {
    this.liveView?.destroy();
    this.liveView = new PhoneLiveView(this, route, snap);
  }

  tickLiveClock() {
    this.liveView?.tick();
  }

  // The Back button sits above the video and never on it.
  titleScreen(route, snap) {
    const { id, at } = route;
    const profileId = store.profileId;
    this.wantEpisodes = at === 'episodes' && !snap;
    this.watchKeep();
    if (keep.isOffline()) {
      const detail = keep.offlineTitleDetail(id);
      if (detail) {
        this.renderTitle(detail, snap, { offline: true });
        if (this.wantEpisodes) {
          this.watchEpisodesCancel();
          this.scrollToEpisode();
        }
      } else {
        this.app.back();
      }
      return;
    }
    const wantSeason = snap?.season ?? store.progress(id)?.s ?? title(id)?.play?.season;
    const cached = source.cachedTitle(profileId, id, wantSeason) ?? (wantSeason ? source.cachedTitle(profileId, id) : null);
    if (cached) {
      if (!source.isDemo) store.syncTitleDetail(profileId, cached);
      this.renderTitle(cached, snap);
    } else {
      const known = title(id);
      const kept = keep.enabled() ? keep.offlineSummary(id) : null;
      let summary = known ?? kept;
      if (summary && kept && !summary.seasons?.length && kept.seasons?.length) {
        summary = { ...summary, seasons: kept.seasons, play: summary.play ?? kept.play };
        this.titleOfflineFallback = true;
      } else if (!known && kept) {
        this.titleOfflineFallback = true;
      }
      if (summary) {
        this.renderTitle({ id, title: summary, seasons: summary.seasons ?? null, episodes: [], similar: [], isSimilarReady: false }, snap, { partial: true });
      } else {
        this.waiting = true;
        this.page('title', el('div', { class: 'hero-empty', 'aria-hidden': 'true' }), emptyRow(3));
        this.el.prepend(this.top());
      }
    }
    if (this.wantEpisodes) this.watchEpisodesCancel();
    if (!source.isDemo) this.renewTitle(profileId, id, wantSeason, snap, this.gen);
  }

  watchEpisodesCancel() {
    this.stopEpisodesCancel?.();
    if (!this.wantEpisodes) return;
    const cancel = () => {
      if (this.autoScrolling) return;
      this.wantEpisodes = false;
      this.stopEpisodesCancel?.();
    };
    const scroller = this.scroller;
    scroller?.addEventListener('scroll', cancel, { passive: true });
    this.el.addEventListener('pointerdown', cancel, true);
    addEventListener('keydown', cancel, true);
    this.stopEpisodesCancel = () => {
      scroller?.removeEventListener('scroll', cancel);
      this.el.removeEventListener('pointerdown', cancel, true);
      removeEventListener('keydown', cancel, true);
      this.stopEpisodesCancel = null;
    };
  }

  scrollToEpisode() {
    if (!this.wantEpisodes || !this.scroller) return false;
    const eps = [...this.el.querySelectorAll('.episode')];
    if (!eps.length) return false;
    const target = eps.find((n) => n.getAttribute('aria-current') === 'true') ?? eps[0];
    const viewH = this.scroller.clientHeight || this.scroller.getBoundingClientRect?.().height || 0;
    const goal = Math.max(0, Math.round(offsetInScroller(this.scroller, target) - viewH / 3));
    this.wantEpisodes = false;
    this.stopEpisodesCancel?.();
    this.autoScrolling = true;
    this.scroller.scrollTo(0, goal);
    this.autoScrolling = false;
    return true;
  }

  renderTitle(detail, snap, { partial = false, offline = false } = {}) {
    this.waiting = false;
    this.keepDoneSig = this.keepDoneSigOf();
    const isOffline = Boolean(offline || keep.isOfflineShown());
    const keepOn = keep.enabled();
    const t = detail.title;
    const id = t.id;
    const rawProgress = store.progress(id);
    const progress = isOffline && t.kind === 'series' && rawProgress?.s && !keep.playable({ id, s: rawProgress.s, e: rawProgress.e })
      ? null
      : rawProgress;
    this.titleId = id;
    const art = artOf(t, { view: 'phone' });
    const slot = el('div', { class: 'picture-video' });
    const picture = el('div', { class: `picture${art.preFaded ? ' is-pre-faded' : ''}` }, slot,
      art.large && el('img', { class: `stage-art is-on${art.heroTall ? ' is-tall' : ''}`, src: art.large, alt: '' }));
    const media = el('div', { class: 'media' }, picture);
    const { trailer } = t;
    const watch = !isOffline ? trailerButton(t, { onclick: () => (this.trailer.frame ? this.trailer.stop() : this.trailer.start(trailer, { asked: true })) }) : null;
    this.trailer = !isOffline ? new Trailer(slot, (on) => { media.classList.toggle('is-trailer', on); }, (state) => paintTrailer(watch, state)) : null;
    const keepCtrl = (keepOn || isOffline) && t.kind === 'movie' && !isUnreleased(t)
      ? keep.button({ title: t, inline: true }, this)
      : null;
    const secondary = isOffline
      ? [keepCtrl?.btn].filter(Boolean)
      : [
        source.can('save') && saveButton(t),
        source.can('dislike') && dislikeButton(t, this.app),
        source.can('watched') && watchedButton(t, this.app),
        keepOn ? keepCtrl?.btn : (source.can('download') && downloadButton(t, this)),
        watch,
      ].filter(Boolean);
    this.similarHeading = el('h2', {}, tr('row.similar'));
    this.similarWall = el('div', { class: 'wall' }, detail.similar?.length
      ? detail.similar.slice(0, 6).map((s, i) => this.card(s, { rowId: 'title', at: i }))
      : (partial || detail.isSimilarReady === false) ? Array.from({ length: 4 }, emptyCard) : []);
    const showSimilar = !isOffline && (detail.similar?.length || partial || detail.isSimilarReady === false);
    this.page('title', media,
      el('div', { class: 'title-text' }, logo(t, LOGO), lengthLine(t, { rated: true }),
        source.can('play') && playButton(t, { named: true, progress, onclick: () => this.play(t, null, null, { row: 'title', at: 0 }) }),
        secondary.length > 0 && el('div', { class: 'title-buttons' }, secondary),
        keepCtrl?.note,
        details(t),
        !isOffline && progress && source.can('unwatch') && el('button', { type: 'button', class: 'btn btn-text title-remove', onclick: () => this.app.unwatch(id) }, tr('watching.remove'))),
      t.kind === 'series' && detail.seasons?.length && this.episodes(t, detail, progress, snap, { offline: isOffline }),
      !isOffline && partial && t.kind === 'series' && !detail.seasons?.length && emptyRow(3),
      showSimilar && this.similarHeading,
      showSimilar && this.similarWall);
    this.el.prepend(this.top());
    if (this.wantEpisodes) this.scrollToEpisode();
    if (!isOffline) this.app.onTitleReady?.(store.profileId, t);
  }

  async renewTitle(profileId, id, season, snap, gen, attempt = 0) {
    const res = await source.titleDetail(profileId, id, season);
    if (gen !== this.gen) return;
    if (res.notReady) {
      if (attempt < TITLE_NOT_READY_MAX) {
        clearTimeout(this.retryTimer);
        const waitMs = res.retryAfter ? res.retryAfter * 1000 : NOT_READY_MS;
        this.retryTimer = setTimeout(() => this.renewTitle(profileId, id, season, snap, gen, attempt + 1), waitMs);
      }
      return;
    }
    if (res.notFound) {
      source.dropStaleTitle(profileId, id);
      if (this.app.stack.length > 1) this.app.back();
      else this.app.open('home');
      return;
    }
    if (!res.ok) return;
    store.syncTitleDetail(profileId, res.data, { isFresh: !keep.hasUnsentPlace(profileId, id) });
    if (this.cancelDownload) return;
    const scrollTop = this.scroller?.scrollTop ?? 0;
    const hadWant = this.wantEpisodes;
    const keepSnap = this.season != null ? { ...(snap ?? {}), season: this.season } : snap;
    this.trailer?.stop();
    this.titleOfflineFallback = false;
    this.el.replaceChildren();
    keep.prune();
    this.renderTitle(res.data, keepSnap);
    if (!(hadWant && !this.wantEpisodes)) this.scroller?.scrollTo(0, scrollTop);
    if (this.wantEpisodes) this.watchEpisodesCancel();
    if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, 0);
  }

  pollSimilar(profileId, id, gen, attempt) {
    if (attempt >= SIMILAR_POLL_MAX) return;
    this.similarTimer = setTimeout(async () => {
      if (gen !== this.gen) return;
      const res = await source.titleDetail(profileId, id, this.season);
      if (gen !== this.gen || !res.ok) return;
      const items = res.data.similar ?? [];
      if (items.length && this.similarWall) {
        this.similarWall.replaceChildren(...items.slice(0, 6).map((s) => this.card(s)));
      } else if (res.data.isSimilarReady && !items.length) {
        this.similarHeading?.remove();
        this.similarWall?.remove();
      }
      if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, attempt + 1);
    }, SIMILAR_POLL_MS);
  }

  top() {
    return el('header', { class: 'phone-top' }, el('button', { type: 'button', class: 'round', 'aria-label': tr('back'), onclick: () => this.app.back() }, icon('back')));
  }

  episodes(t, detail, progress, snap, { offline = false } = {}) {
    const list = el('div', { class: 'episodes' });
    const seasons = detail.seasons;
    const seasonCache = new Map();
    for (const s of seasons) if (Array.isArray(s.episodes)) seasonCache.set(s.n, s.episodes);
    if (detail.season && detail.episodes?.length) seasonCache.set(detail.season, detail.episodes);

    const next = nextEpisodePlace(t, progress);
    const candidate = snap?.season ?? next?.s ?? detail.season ?? seasons[0].n;
    const wanted = seasons.some((s) => s.n === candidate) ? candidate : seasons[0].n;
    const pick = el('select', { class: 'season-pick', 'aria-label': tr('season.label') }, seasons.map((s) => el('option', { value: s.n }, tr('season', { n: s.n }))));
    pick.value = String(wanted);
    const canPlay = source.can('play');
    const keepOn = keep.enabled() || offline;
    const paint = (seasonNum, eps) => {
      if (!eps) {
        list.replaceChildren(...Array.from({ length: 3 }, emptyCard));
        return;
      }
      list.replaceChildren(...eps.map((e, idx) => {
        const here = progress?.s === seasonNum && progress.e === e.n;
        const isNext = Boolean(next && next.s === seasonNum && next.e === e.n);
        const pct = here ? progress.at : (e.at > 0 ? e.at : 0);
        const watched = isEpisodeWatched(t.id, seasonNum, e.n);
        const epBtn = attachContext(el('button', { type: 'button', class: 'episode', 'aria-current': isNext ? 'true' : null, 'data-watched': watched ? '1' : null, onclick: () => { if (canPlay) this.play(t, seasonNum, e.n, { row: 'title', at: idx }); } },
          el('span', { class: 'face' }, e.still && watchLoad(el('img', { class: 'art', src: e.still, alt: '', loading: 'lazy', decoding: 'async' })), episodeCheck(watched), !watched && pct > 0 && bar(pct)),
          el('span', { class: 'episode-text' }, el('b', {}, `${e.n}. ${e.name}`), e.runtime && el('span', { class: 'episode-time' }, duration(e.runtime))),
          el('span', { class: 'episode-about' }, e.synopsis)), { kind: 'episode', title: t, season: seasonNum, episode: e, at: idx });
        if (!keepOn) return epBtn;
        if (isUnreleased(e)) return el('div', { class: 'episode-item is-unreleased' }, epBtn);
        const ctrl = keep.button({ title: t, season: seasonNum, episode: e }, this);
        return el('div', { class: 'episode-item' }, epBtn, ctrl.btn, ctrl.note);
      }));
      if (list.isConnected) keep.prune();
    };
    const fill = async () => {
      const seasonNum = this.season = Number(pick.value);
      const eps = seasonCache.get(seasonNum) ?? null;
      const fallbackEps = !eps && !offline && keep.enabled()
        ? (keep.offlineSummary(t.id)?.seasons?.find((s) => s.n === seasonNum)?.episodes ?? null)
        : null;
      paint(seasonNum, eps ?? fallbackEps);
      if (eps || source.isDemo || offline) return;
      const gen = this.gen;
      const res = await source.titleDetail(store.profileId, t.id, seasonNum);
      if (gen !== this.gen || !res.ok || !list.isConnected) return;
      seasonCache.set(seasonNum, res.data.episodes);
      if (this.season === seasonNum) {
        paint(seasonNum, res.data.episodes);
        if (this.wantEpisodes) this.scrollToEpisode();
      }
    };
    pick.addEventListener('change', () => { this.wantEpisodes = false; this.stopEpisodesCancel?.(); fill(); });
    fill();
    return el('section', { class: 'season' }, seasons.length > 1 ? pick : el('h2', {}, tr('episodes.label')), list);
  }

  // Before the loading screen.
  hush() { this.trailer?.stop(); }

  playScreen(route, snap) {
    this.player = new Player(route, snap?.player, this);
    this.titleId = route.id ?? null;
    this.el.append(this.player.el);
  }

  aboutScreen() {
    this.page('about', about(this.app).node);
    this.el.prepend(this.top());
  }

  historyScreen() {
    this.historyCtrl = createHistoryPage(this);
    this.page('history', this.historyCtrl.node);
    this.el.prepend(this.top());
  }

  whyScreen(route) {
    this.whyCtrl = buildWhyPage(this.app, route);
    this.scroller = el('div', { class: 'why-wrap' }, this.whyCtrl.node);
    this.el.append(this.scroller);
  }

  // Takes off one layer inside this screen, if there is one.
  peel() { return backAsk(this) || closeLoading(this) || (this.player ? this.player.peel() : this.unsearch?.() ?? false); }

  key(name) {
    if (name !== 'back') return false;
    this.app.back();
    return true;
  }

  destroy() {
    removeEventListener('keydown', this.onKey, true);
    this.el.removeEventListener('pointerdown', this.onPointer, true);
    this.reset();
    this.el.remove();
  }
}
