// The desktop view: mouse and keyboard. Hover or focus on a card drives the takeover.
import { about } from './about.js';
import { askKey, backAsk, closeAsk } from './ask.js';
import { codeForm } from './connect.js';
import { withDots } from './context.js';
import { dislikeButton, setDislike } from './dislike.js';
import { bar, button, card, downloadButton, el, emptyCard, emptyRow, fitWords, icon, lookAgain, paintCardTick, playButton, saveButton, trailerButton, watchLoad } from './dom.js';
import { facePicker } from './face-pick.js';
import { createHistoryPage } from './history.js';
import { details, glance, lead, pageLead } from './info.js';
import { tr } from './language.js';
import { duration, nextEpisodePlace, playRoute, title } from './library.js';
import { DesktopLiveView, liveTile } from './live-view.js';
import { closeLoading, play } from './loading.js';
import { mePage } from './me.js';
import { Glider, TIME, enterPage, swapPage } from './motion.js';
import { opening } from './opening.js';
import { Picks } from './pick.js';
import { Player } from './player.js';
import { buildRail } from './rail.js';
import { searchMenu } from './search.js';
import { shownTracker } from './shown.js';
import { source } from './source.js';
import { Stage } from './stage.js';
import { store } from './store.js';
import { episodeCheck, isEpisodeWatched, toggleElsewhereTick, watchedButton } from './watched.js';
import { buildWhyPage } from './why.js';

const LOGO = { maxW: 360, maxH: 112, area: 24000 };
const ROWS_AHEAD = 3;
const INITIAL_ROWS = 6;
const HOVER_MS = 140;
const NOT_READY_MS = 10000;
const TITLE_NOT_READY_MAX = 3;
const FIRST_MORE_MS = 30000;
const SIMILAR_POLL_MS = 3000;
const SIMILAR_POLL_MAX = 10;
const DESK_ROW_HEIGHT = 210;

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
  const p = row.watching ? store.progress(t.id) : null;
  const c = t.chart ? `${t.chart.list}/${t.chart.country ?? ''}/${t.chart.rank ?? ''}` : '';
  return `${t.id}:${t.card ?? ''}:${t.logo ?? ''}:${c}:${p ? `${p.s ?? ''}/${p.e ?? ''}/${Math.round((p.at ?? 0) * 100)}` : ''}`;
}).join(',')}`;

// The item in the line above or below that is closest from side to side. Cards differ in width.
function nearestInLine(items, here, dir) {
  const box = (n) => n.getBoundingClientRect();
  const { top, left, width } = box(here);
  const beyond = items.filter((n) => (dir === 'down' ? box(n).top > top + 4 : box(n).top < top - 4)).map((n) => [n, box(n)]);
  const line = beyond.reduce((best, [, b]) => (dir === 'down' ? Math.min(best, b.top) : Math.max(best, b.top)), dir === 'down' ? Infinity : -Infinity);
  const off = ([, b]) => Math.abs(b.left + b.width / 2 - left - width / 2);
  return beyond.filter(([, b]) => Math.abs(b.top - line) < 4).sort((a, b) => off(a) - off(b))[0]?.[0];
}

export class DesktopView {
  constructor(root, app) {
    this.app = app;
    this.el = el('div', { class: 'desk' });
    root.replaceChildren(this.el);
    this.stage = this.makeStage();
    this.glider = new Glider();
    this.hoverGlider = new Glider({ soft: true });
    this.hasKeyboard = true; // the player shows its sound and full screen buttons
    this.gen = 0;
    this.el.addEventListener('focusin', (event) => this.glider.move(event.target, { duration: TIME.glideTv }));
    this.el.addEventListener('mouseover', (event) => {
      const item = event.target?.closest?.('.rail-item, .setting, .ask .btn, .panel .choice, .people .person, .pills .btn');
      if (item && !item.hasAttribute('disabled') && !item.classList.contains('is-focus')) this.hoverGlider.move(item, { duration: TIME.glideMouse });
      else if (!item) this.hoverGlider.clear();
    });
    this.el.addEventListener('mouseleave', () => this.hoverGlider.clear());
  }

  // Resting on a title starts nothing here. Only the Trailer button does.
  makeStage() { return new Stage({ onTrailer: this.app.onTrailer, may: () => this.app.trailersPlay, view: 'desktop' }); }

  trailerButton(t) { return trailerButton(t, { onclick: () => this.stage.toggleTrailer() }); }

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
    this.wantEpisodes = false;
    this.autoScrolling = false;
    closeLoading(this, { force: true });
    closeAsk(this, { immediate: true });
    this.glider.clear();
    this.hoverGlider.clear();
    clearTimeout(this.hover);
    this.stage.clear();
    this.below?.clear();
    this.below = this.unsearch = null;
    this.player?.destroy();
    this.liveView?.destroy();
    this.liveView = null;
    this.life?.stop();
    this.life = null;
    this.watcher?.disconnect();
    this.player = this.scroller = this.titleId = this.route = null;
    this.season = this.picks = this.code = null;
    this.waiting = false;
    this.rowRecords = new Map();
    this.homeRows = null;
    this.homeRendered = 0;
    this.endNode = null;
    this.frozenElsewhere = null;
    this.el.className = 'desk';
    this.el.replaceChildren();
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
    const { node, buttons, life, first } = opening(this.app);
    this.life = life;
    this.el.append(node);
    for (const b of buttons) for (const type of ['mouseenter', 'focus']) b.addEventListener(type, () => life.wake(b));
    if (first) {
      life.wake(first);
      first.focus();
    }
  }

  // The household code.
  connecting() {
    this.reset();
    this.code = codeForm(this.app);
    this.el.append(this.code.node);
    this.code.input.focus();
  }

  mark(node) {
    this.glider.move(node, { duration: TIME.glideTv });
    node?.focus?.({ preventScroll: true });
  }

  toTop() {
    this.scroller?.scrollTo?.(0, 0);
  }

  show(route, snap, { quiet = false } = {}) {
    if (!quiet && route.name !== 'search') swapPage(this.el);
    this.reset();
    this.route = route;
    if (route.name !== 'play' && document.fullscreenElement) document.exitFullscreen();
    this[`${route.name}Screen`](route, snap);
    if (route.name !== 'search' && route.name !== 'live') this.scrollBack(snap);
    this.fit();
    if (!quiet) enterPage(this.scroller);
    if (route.name === 'live') return;
    const cards = [...this.el.querySelectorAll('.card')];
    let back = null;
    if (snap?.rowId != null && snap.col >= 0) {
      const rowEl = [...this.el.querySelectorAll('.row')].find((r) => r.dataset.row === snap.rowId);
      const rowCards = rowEl ? [...rowEl.querySelectorAll('.card')] : [];
      if (rowCards.length) back = rowCards[Math.min(snap.col, rowCards.length - 1)];
    }
    if (!back && snap?.focus) back = cards[Math.min(snap.focus - 1, cards.length - 1)] ?? null;
    if (snap?.channel && back?.dataset.channel !== snap.channel) back = cards.find((c) => c.dataset.channel === snap.channel) ?? back;
    this.mark(back);
    if (snap?.setting) this.mark(this.el.querySelectorAll('.setting')[snap.setting - 1]);
  }

  fit() { this.el.querySelectorAll('.synopsis, .episode-about').forEach(fitWords); }

  scrollBack(snap) {
    if (snap?.scroll) this.scroller?.scrollTo(0, snap.scroll);
    this.el.querySelectorAll('.track').forEach((track, i) => {
      const rowId = track.closest?.('.row')?.dataset?.row ?? null;
      const byRow = rowId && snap?.trackByRow && Object.prototype.hasOwnProperty.call(snap.trackByRow, rowId) ? snap.trackByRow[rowId] : null;
      track.scrollLeft = byRow ?? snap?.tracks?.[i] ?? 0;
    });
  }

  snapshot() {
    const cards = [...this.el.querySelectorAll('.card')];
    const activeCard = document.activeElement?.closest?.('.card') ?? null;
    const activeRow = activeCard?.closest?.('.row') ?? null;
    const rowId = activeRow?.dataset?.row ?? null;
    const col = activeRow ? [...activeRow.querySelectorAll('.card')].indexOf(activeCard) : -1;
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
      cards: cards.length,
      focus: cards.indexOf(document.activeElement) + 1,
      rowId,
      col,
      channel: document.activeElement?.dataset?.channel ?? null,
      live: this.liveView?.snapshot() ?? null,
      setting: [...this.el.querySelectorAll('.setting')].indexOf(document.activeElement) + 1,
      season: this.season,
      query: store.query,
      genre: store.genre,
      search: this.searchSnap?.() ?? null,
      pick: store.me.pick,
      title: this.titleId,
    };
  }

  // Takeover ----------------------------------------------------------------

  feature(t, { now = false, pickHero = false, from = null } = {}) {
    if (!t) return;
    this.titleId = t.id;
    const playFrom = from ?? (pickHero ? { row: 'hero', at: 0 } : null);
    const actions = [
      source.can('play') && playButton(t, { onclick: () => this.play(t, null, null, playFrom) }),
      pickHero && source.can('save') && saveButton(t),
      this.trailerButton(t),
    ].filter(Boolean);
    this.stage.show({
      key: `${pickHero ? 'hero-pick' : 'card'}:${t.id}`,
      title: t,
      info: () => lead(t, LOGO),
      actions: actions.length ? () => actions : null,
      line: () => glance(t),
      dots: !pickHero && this.set?.includes(t) && { count: this.set.length, at: this.set.indexOf(t), pick: (i) => this.feature(this.set[i], { now: true }) },
    }, { now });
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

  makeCard(t, opts = {}) {
    const watching = typeof opts === 'boolean' ? opts : Boolean(opts?.watching);
    const removable = typeof opts === 'object' && opts !== null ? Boolean(opts.removable || watching) : watching;
    const soon = typeof opts === 'object' && opts !== null ? Boolean(opts.soon) : false;
    const elsewhere = typeof opts === 'object' && opts !== null ? Boolean(opts.elsewhere) : false;
    const row = typeof opts === 'object' && opts !== null ? (opts.row ?? null) : null;
    const rowId = typeof opts === 'object' && opts !== null ? (opts.rowId ?? null) : null;
    const at = typeof opts === 'object' && opts !== null ? (opts.at ?? 0) : 0;
    const plain = typeof opts === 'object' && opts !== null ? Boolean(opts.plain) : false;
    const canPlay = source.can('play');
    const from = rowId ? { row: rowId, at } : null;
    const node = card(t, {
      watching,
      soon,
      tick: elsewhere,
      ticked: elsewhere && store.isTitleWatched(t.id),
      'data-shown-id': rowId ? t.id : null,
      'data-shown-row': rowId,
      'data-shown-at': rowId ? String(at) : null,
      onclick: () => (elsewhere
        ? this.tickCard(row, t, node)
        : watching && canPlay ? this.play(t, null, null, from) : this.app.go({ name: 'title', id: t.id })),
    });
    if (!plain) {
      // The mouse has to stay a moment, so crossing cards on the way to Play changes nothing.
      node.addEventListener('mouseenter', () => { this.hover = setTimeout(() => this.feature(t, { from }), HOVER_MS); });
      node.addEventListener('mouseleave', () => clearTimeout(this.hover));
      node.addEventListener('focus', () => this.feature(t, { from }));
    }
    return withDots(node, { kind: 'title', title: t, rowId, at, removable, openFirst: elsewhere }, this, {
      boxClass: elsewhere ? 'card-box is-tick' : 'card-box',
    });
  }

  makeChannelCard(c, now) {
    const node = liveTile(c, now, { onclick: () => { node.focus({ preventScroll: true }); this.app.go({ name: 'play', channel: c.id }); } });
    return withDots(node, { kind: 'channel', channel: c }, this);
  }

  rail() {
    return buildRail(this.app).node;
  }

  browse() {
    this.set = null;
    this.scroller = el('div', { class: 'desk-rows' });
    this.el.append(this.stage.el, this.scroller, this.rail());
  }

  addRow(row) {
    const section = this.row(row);
    this.rowRecords.set(row.id, { section, sig: rowSig(row) });
    this.scroller.append(section);
  }

  trackRow(name, items, id = null) {
    const track = el('div', { class: 'track' }, items);
    const turn = (dir) => () => track.scrollBy({ left: dir * track.clientWidth * 0.8 });
    const arrow = (kind, dir) => el('button', { type: 'button', class: `arrow arrow-${kind}`, tabindex: '-1', 'aria-label': tr(dir > 0 ? 'more' : 'back'), onclick: turn(dir) }, icon(kind));
    const section = el('section', { class: 'row', 'data-row': id }, el('h2', {}, name),
      el('div', { class: 'track-box' }, track, arrow('back', -1), arrow('next', 1)));
    const ends = () => {
      section.classList.toggle('at-start', track.scrollLeft < 4);
      section.classList.toggle('at-end', track.scrollLeft + track.clientWidth > track.scrollWidth - 4);
    };
    track.addEventListener('scroll', ends, { passive: true });
    ends();
    return section;
  }

  row(row) {
    const rowId = row.key || row.id;
    return this.trackRow(row.name, row.items.map((t, i) => this.makeCard(t, {
      watching: row.watching,
      removable: row.removable,
      soon: row.soon,
      elsewhere: row.elsewhere,
      row,
      plain: row.plain,
      rowId,
      at: i,
    })), row.id);
  }

  addGrid(name, items) {
    this.scroller.append(el('section', { class: 'row' }, el('h2', {}, name), el('div', { class: 'wall' }, items)));
  }

  // Screens -----------------------------------------------------------------

  homeScreen(route, snap) {
    const profileId = store.profileId;
    const cached = source.cachedHome(profileId);
    if (cached && cached.rows.length) {
      if (!source.isDemo) store.syncHomeProgress(profileId, cached);
      this.renderHome(cached, snap);
    } else {
      this.waiting = true;
      this.browse();
      this.scroller.append(...Array.from({ length: 3 }, () => emptyRow(6)));
    }
    if (!source.isDemo) this.renewHome(profileId, snap, this.gen);
  }

  growHome(count = ROWS_AHEAD, { observeShown = true } = {}) {
    if (!this.homeRows || !this.endNode) return;
    const end = Math.min(this.homeRows.length, this.homeRendered + count);
    while (this.homeRendered < end) this.addRow(this.homeRows[this.homeRendered++]);
    this.scroller.append(this.endNode);
    if (this.homeRendered >= this.homeRows.length) {
      this.watcher?.disconnect();
      if (!this.endNode.children.length) this.endNode.append(el('p', {}, tr('row.end')));
    } else lookAgain(this.watcher, this.endNode);
    if (observeShown) shownTracker.observeCards(this.scroller, store.profileId);
  }

  renderHome(data, snap) {
    this.waiting = false;
    this.browse();
    const pickHero = data.hero?.from === 'pick' ? data.hero.title : null;
    const hasContinue = data.rows.some((r) => r.watching);
    if (!pickHero && !hasContinue && data.featured?.length) this.set = data.featured;

    if (source.isDemo && data.firstRows) {
      data.firstRows.forEach((row) => this.addRow(row));
      this.feature(title(snap?.title) ?? pickHero ?? this.set?.[0] ?? data.firstRows[0]?.items[0], { now: true, pickHero: Boolean(pickHero && !snap?.title) });
      const more = [...data.deeperRows];
      const end = el('div', { class: 'row-end' });
      const grow = () => {
        more.splice(0, ROWS_AHEAD).forEach((row) => this.addRow(row));
        this.scroller.append(end);
        if (more.length) { lookAgain(this.watcher, end); return; }
        this.watcher.disconnect();
        end.append(el('p', {}, tr('row.end')));
      };
      this.watcher = new IntersectionObserver((hits) => { if (hits.some((h) => h.isIntersecting)) grow(); }, { root: this.scroller, rootMargin: '600px' });
      grow();
      while (more.length && this.el.querySelectorAll('.card').length < (snap?.cards ?? 0)) grow();
      return;
    }

    this.homeRows = data.rows;
    this.homeRendered = 0;
    this.endNode = el('div', { class: 'row-end' });
    this.watcher = new IntersectionObserver((hits) => { if (hits.some((h) => h.isIntersecting)) this.growHome(); }, { root: this.scroller, rootMargin: '600px' });
    this.growHome(INITIAL_ROWS, { observeShown: false });
    while (this.homeRendered < this.homeRows.length
      && ((snap?.rowId && !this.rowRecords.has(snap.rowId)) || this.el.querySelectorAll('.card').length < (snap?.cards ?? 0))) {
      this.growHome(ROWS_AHEAD, { observeShown: false });
    }
    const initial = title(snap?.title) ?? pickHero ?? (data.hero?.from === 'continue' ? data.hero.title : null) ?? this.set?.[0] ?? data.rows[0]?.items[0];
    this.feature(initial, { now: true, pickHero: Boolean(pickHero && !snap?.title) });
    if (pickHero && !snap?.focus) this.el.querySelector('.stage-actions .btn-main')?.focus({ preventScroll: true });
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
    if (this.waiting) {
      this.rowRecords.clear();
      this.el.replaceChildren();
      this.stage.clear();
      this.renderHome(res.data, snap);
      this.fit();
      if (afterNotReady) this.moreRowsTimer = setTimeout(() => this.renewHome(profileId, null, gen), FIRST_MORE_MS);
      return;
    }
    this.patchHome(res.data);
    this.app.onHomeReady?.(profileId, res.data);
  }

  // Background renewal on desktop: keeps scroll, focus and featured title untouched.
  patchHome(data) {
    if (this.ask || this.loading) return;
    const nextRows = this.mergeFrozenElsewhere(data.rows);
    const active = document.activeElement;
    const activeCard = active?.closest?.('.card');
    const activeRowId = activeCard?.closest?.('.row')?.dataset?.row ?? null;
    const activeTitleId = activeCard?.dataset?.id ?? null;
    const activeIdx = activeRowId ? nextRows.findIndex((r) => r.id === activeRowId) : -1;
    const wantRendered = Math.min(nextRows.length, Math.max(this.homeRendered || INITIAL_ROWS, INITIAL_ROWS, activeIdx >= 0 ? activeIdx + 1 : 0));
    const renderedNext = nextRows.slice(0, wantRendered);
    const nextSigs = renderedNext.map(rowSig);
    const oldIds = [...this.rowRecords.keys()];
    if (oldIds.length === renderedNext.length && oldIds.every((id, i) => id === renderedNext[i].id && this.rowRecords.get(id)?.sig === nextSigs[i])) {
      this.homeRows = nextRows;
      this.syncTickCards();
      return;
    }

    const scrollTop = this.scroller?.scrollTop ?? 0;
    const trackScrolls = new Map([...this.rowRecords].map(([id, { section }]) => [id, section.querySelector('.track')?.scrollLeft ?? 0]));
    const oldRecords = new Map(this.rowRecords);

    this.rowRecords.clear();
    const hasContinue = nextRows.some((r) => r.watching);
    this.set = !hasContinue && data.featured?.length ? data.featured : null;

    const nodes = [];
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
    this.homeRows = nextRows;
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

    if (activeTitleId) {
      const rowEl = activeRowId ? this.rowRecords.get(activeRowId)?.section : null;
      const same = [...(rowEl?.querySelectorAll('.card') ?? []), ...this.scroller.querySelectorAll('.card')]
        .find((c) => c.dataset.id === activeTitleId);
      if (same) same.focus({ preventScroll: true });
    }
    this.syncTickCards();
    shownTracker.observeCards(this.scroller, store.profileId);
  }

  savedScreen() {
    const profileId = store.profileId;
    const cached = source.cachedSaved(profileId);
    if (cached) {
      this.renderSaved(cached);
    } else {
      this.waiting = true;
      this.browse();
      this.scroller.append(...Array.from({ length: 2 }, () => emptyRow(6)));
    }
    if (!source.isDemo) this.renewSaved(profileId, this.gen);
  }

  renderSaved(data) {
    this.waiting = false;
    this.browse();
    const rows = data.rows ?? [];
    if (rows.length) {
      if (rows.some((r) => r.key?.startsWith('list_'))) {
        rows.forEach((row) => this.addRow(row));
      } else {
        const [first, ...rest] = rows;
        this.addGrid(first.name || tr('menu.saved'), first.items.map((t, i) => this.makeCard(t, { rowId: first.key || first.id || 'saved', at: i })));
        rest.forEach((row) => this.addRow(row));
      }
      this.feature(rows[0].items[0], { now: true });
      shownTracker.observeCards(this.scroller, store.profileId);
    } else {
      this.el.append(el('div', { class: 'empty' }, el('h1', {}, tr('menu.saved')), el('p', {}, tr('saved.empty'))));
    }
  }

  async renewSaved(profileId, gen) {
    const res = await source.saved(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewSaved(profileId, gen), NOT_READY_MS);
      return;
    }
    if (!res.ok) return;
    const scrollTop = this.scroller?.scrollTop ?? 0;
    const activeTitleId = document.activeElement?.closest?.('.card')?.dataset?.id ?? null;
    const nextSig = (res.data.rows ?? []).map(rowSig).join(';');
    if (!this.waiting && this.savedSig === nextSig) return;
    this.savedSig = nextSig;
    this.el.replaceChildren();
    this.stage.clear();
    this.renderSaved(res.data);
    this.scroller?.scrollTo(0, scrollTop);
    if (activeTitleId) {
      const same = [...(this.scroller?.querySelectorAll('.card') ?? [])].find((c) => c.dataset.id === activeTitleId);
      if (same) same.focus({ preventScroll: true });
    }
  }

  // One title, large. The arrow keys show another.
  pickScreen() {
    const profileId = store.profileId;
    this.el.classList.add('is-pick');
    const cached = source.cachedPick(profileId);
    if (cached) {
      this.renderPick(cached.picks);
    } else {
      this.waiting = true;
      this.el.append(this.stage.el, this.rail());
    }
    if (!source.isDemo) this.renewPick(profileId, this.gen);
  }

  renderPick(items) {
    this.waiting = false;
    this.picks = new Picks(this.app.here.snap?.pick, items);
    this.el.replaceChildren(this.stage.el, this.rail());
    if (!this.picks.title) {
      this.el.append(el('div', { class: 'empty' }, el('h1', {}, tr('menu.pick')), el('p', {}, tr('pick.empty'))));
      return;
    }
    this.showPick();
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

  showPick() {
    const t = this.picks.title;
    if (!t) return;
    this.titleId = t.id;
    const picks = this.picks;
    const canPlay = source.can('play');
    const canDislike = source.can('dislike');
    const refreshAfterPick = () => {
      if (this.picks !== picks) return;
      if (!picks.title) {
        this.renderPick([]);
        return;
      }
      if (this.el.querySelector('.empty')) {
        this.renderPick(picks.list);
        return;
      }
      this.showPick();
    };
    const dislikeBtn = canDislike ? button(tr('ctx.dislike'), 'dislike', {
      class: 'pick-dislike',
      onclick: () => {
        const cur = picks.title;
        if (!cur) return;
        const removed = picks.remove(cur.id);
        refreshAfterPick();
        setDislike(this.app, cur, true, {
          keepInPlace: true,
          showUndo: true,
          onUndo: () => {
            setDislike(this.app, cur, false, { keepInPlace: true });
            if (this.picks === picks && removed) {
              picks.restore(removed.title, removed.at);
              refreshAfterPick();
            }
          },
          onRollback: () => {
            if (this.picks === picks && removed) {
              picks.restore(removed.title, removed.at);
              refreshAfterPick();
            }
          },
        });
      },
    }) : null;
    this.stage.show({
      key: `pick:${t.id}`,
      title: t,
      pick: true,
      info: () => lead(t, LOGO),
      line: () => glance(t),
      actions: () => [
        canPlay ? playButton(t, { onclick: () => this.play(t, null, null, { row: 'pick', at: 0 }) }) : button(tr('watching.open'), null, { class: 'btn-main', onclick: () => this.app.go({ name: 'title', id: t.id }) }),
        button(tr('pick.other'), 'next', { onclick: () => this.turnPick(1, '.pick-other'), class: 'pick-other' }),
        dislikeBtn,
        this.trailerButton(t),
      ].filter(Boolean),
    }, { now: true });
  }

  turnPick(dir, focus = '.btn-main') {
    if (!this.picks?.turn(dir)) return;
    this.showPick();
    this.el.querySelector(focus)?.focus();
  }

  // The page of whoever is watching, with their settings on it.
  settingsScreen() {
    const { node, life } = mePage(this.app);
    this.life = life;
    this.scroller = el('div', { class: 'desk-page' }, node);
    this.el.append(this.scroller, this.rail(), this.backButton());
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
      const idx = [...this.el.querySelectorAll('.setting')].indexOf(document.activeElement);
      this.life?.stop();
      const { node, life } = mePage(this.app);
      this.life = life;
      this.scroller.replaceChildren(node);
      if (idx >= 0) this.el.querySelectorAll('.setting')[idx]?.focus({ preventScroll: true });
    }
  }

  // Profile picture editor — large moving face above, 22 animals in a grid, 8 colours below.
  faceScreen() {
    const editor = facePicker(this.app, { hoverPreview: true });
    this.life = editor.life;
    this.scroller = el('div', { class: 'desk-page' }, editor.node);
    this.el.append(this.scroller, this.rail(), this.backButton());
    editor.animalButtons[editor.startIndex]?.focus({ preventScroll: true });
  }

  backButton() { return el('button', { type: 'button', class: 'round desk-back', 'aria-label': tr('back'), onclick: () => this.app.back() }, icon('back')); }

  // The main page stays dimly in view under the search menu. Results cover it, one layer deeper.
  searchScreen(route, snap) {
    const main = this.app.stack[0];
    const mainSnap = this.app.snapOf(main);
    const cached = source.cachedHome(store.profileId);
    if (cached && cached.rows.length) {
      this.renderHome(cached, mainSnap);
      this.watcher?.disconnect();
      this.stage.freeze();
      this.below = this.stage;
      this.stage = this.makeStage();
      this.el.querySelector('.rail')?.remove();
      this.el.replaceChildren(el('div', { class: 'below', inert: true, 'aria-hidden': 'true' }, [...this.el.children]));
      this.scrollBack(mainSnap);
    } else {
      this.el.replaceChildren();
    }

    const { node, input, clear, stop, snapshot } = searchMenu(snap, (t) => this.app.go({ name: 'title', id: t.id }), (row) => this.row({ ...row, plain: true }), {
      onChannel: (c) => this.app.go({ name: 'play', channel: c.id }),
      channelItem: (c, now) => this.makeChannelCard(c, now),
      titleItem: (t, i) => this.makeCard(t, { plain: true, rowId: 'search', at: i }),
    });
    this.unsearch = clear;
    this.stopSearch = stop;
    this.searchSnap = snapshot;
    this.scroller = node;
    this.el.append(node, this.rail());
    node.scrollTop = snap?.scroll ?? 0;
    if (!snap?.focus) input.focus();
  }

  liveScreen(route, snap) {
    this.liveView?.destroy();
    this.liveView = new DesktopLiveView(this, route, snap);
  }

  tickLiveClock() {
    this.liveView?.tick();
  }

  titleScreen(route, snap) {
    const { id, at } = route;
    const profileId = store.profileId;
    this.wantEpisodes = at === 'episodes' && !snap;
    const wantSeason = snap?.season ?? store.progress(id)?.s ?? title(id)?.play?.season;
    const cached = source.cachedTitle(profileId, id, wantSeason) ?? (wantSeason ? source.cachedTitle(profileId, id) : null);
    if (cached) {
      if (!source.isDemo) store.syncTitleDetail(profileId, cached);
      this.renderTitle(cached, snap);
    } else {
      const summary = title(id);
      if (summary) {
        this.renderTitle({ id, title: summary, seasons: summary.seasons ?? null, episodes: [], similar: [], isSimilarReady: false }, snap, { partial: true });
      } else {
        this.waiting = true;
        this.scroller = el('div', { class: 'desk-page desk-title' }, this.stage.el, emptyRow(6));
        this.el.append(this.scroller, this.rail(), this.backButton());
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

  renderTitle(detail, snap, { partial = false } = {}) {
    this.waiting = false;
    const t = detail.title;
    const id = t.id;
    const progress = store.progress(id);
    this.set = null;
    this.titleId = id;
    const actions = [
      source.can('play') && playButton(t, { named: true, onclick: () => this.play(t, null, null, { row: 'title', at: 0 }) }),
      source.can('save') && saveButton(t),
      source.can('dislike') && dislikeButton(t, this.app),
      source.can('watched') && watchedButton(t, this.app),
      source.can('download') && downloadButton(t, this),
      this.trailerButton(t),
    ].filter(Boolean);
    this.stage.show({
      key: `page:${id}`,
      title: t,
      info: () => pageLead(t, LOGO),
      actions: actions.length ? () => actions : null,
      more: () => details(t),
    }, { now: true });
    this.scroller = el('div', { class: 'desk-page desk-title' }, this.stage.el);
    if (t.kind === 'series' && detail.seasons?.length) this.scroller.append(this.episodes(t, detail, progress, snap));
    else if (partial && t.kind === 'series') this.scroller.append(emptyRow(6));

    this.similarBlock = el('section', { class: 'block' }, el('h2', {}, tr('row.similar')),
      el('div', { class: 'wall' }, detail.similar?.length
        ? detail.similar.map((s, i) => this.makeCard(s, { plain: true, rowId: 'title', at: i }))
        : (partial || detail.isSimilarReady === false) ? Array.from({ length: 6 }, emptyCard) : []));
    if (detail.similar?.length || partial || detail.isSimilarReady === false) this.scroller.append(this.similarBlock);
    this.el.append(this.scroller, this.rail(), this.backButton());
    if (this.wantEpisodes) { this.fit(); this.scrollToEpisode(); }
    this.app.onTitleReady?.(store.profileId, t);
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
    store.syncTitleDetail(profileId, res.data, { isFresh: true });
    if (this.cancelDownload) return;
    const scrollTop = this.scroller?.scrollTop ?? 0;
    const hadWant = this.wantEpisodes;
    const keepSnap = this.season != null ? { ...(snap ?? {}), season: this.season } : snap;
    const activeCardId = document.activeElement?.closest?.('.card')?.dataset?.id ?? null;
    this.el.replaceChildren();
    this.stage.clear();
    this.renderTitle(res.data, keepSnap);
    this.fit();
    if (!(hadWant && !this.wantEpisodes)) this.scroller?.scrollTo(0, scrollTop);
    if (this.wantEpisodes) this.watchEpisodesCancel();
    if (activeCardId) {
      const same = [...(this.scroller?.querySelectorAll('.card') ?? [])].find((c) => c.dataset.id === activeCardId);
      if (same) same.focus({ preventScroll: true });
    }
    if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, 0);
  }

  pollSimilar(profileId, id, gen, attempt) {
    if (attempt >= SIMILAR_POLL_MAX) return;
    this.similarTimer = setTimeout(async () => {
      if (gen !== this.gen) return;
      const res = await source.titleDetail(profileId, id, this.season);
      if (gen !== this.gen || !res.ok) return;
      const items = res.data.similar ?? [];
      if (items.length && this.similarBlock) {
        const wall = this.similarBlock.querySelector('.wall');
        wall.replaceChildren(...items.map((s, i) => this.makeCard(s, { plain: true, rowId: 'title', at: i })));
        if (!this.similarBlock.isConnected) this.scroller?.append(this.similarBlock);
      } else if (res.data.isSimilarReady && !items.length) {
        this.similarBlock?.remove();
      }
      if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, attempt + 1);
    }, SIMILAR_POLL_MS);
  }

  episodes(t, detail, progress, snap) {
    const list = el('div', { class: 'episodes' });
    const seasons = detail.seasons;
    const seasonCache = new Map();
    for (const s of seasons) if (Array.isArray(s.episodes)) seasonCache.set(s.n, s.episodes);
    if (detail.season && detail.episodes?.length) seasonCache.set(detail.season, detail.episodes);

    const next = nextEpisodePlace(t, progress);
    const wanted = snap?.season ?? next?.s ?? detail.season;
    let at = Math.max(0, seasons.findIndex((s) => s.n === wanted));
    const canPlay = source.can('play');
    const pills = seasons.map((s, i) => button(tr('season', { n: s.n }), null, { class: 'btn-text', onclick: () => { this.wantEpisodes = false; this.stopEpisodesCancel?.(); at = i; showSeason(); } }));
    const paint = (seasonNum, eps) => {
      this.season = seasonNum;
      pills.forEach((p, i) => p.classList.toggle('is-current', i === at));
      if (!eps) {
        list.replaceChildren(...Array.from({ length: Math.min(4, seasons[at].count || 4) }, emptyCard));
        return;
      }
      list.replaceChildren(...eps.map((e, idx) => {
        const here = progress?.s === seasonNum && progress.e === e.n;
        const isNext = Boolean(next && next.s === seasonNum && next.e === e.n);
        const pct = here ? progress.at : (e.at > 0 ? e.at : 0);
        const watched = isEpisodeWatched(t.id, seasonNum, e.n);
        const epBtn = el('button', { type: 'button', class: 'episode', 'aria-current': isNext ? 'true' : null, 'data-watched': watched ? '1' : null, onclick: () => { if (canPlay) this.play(t, seasonNum, e.n, { row: 'title', at: idx }); } },
          el('span', { class: 'face' }, e.still && watchLoad(el('img', { class: 'art', src: e.still, alt: '', loading: 'lazy', decoding: 'async' })), episodeCheck(watched), !watched && pct > 0 && bar(pct)),
          el('span', { class: 'episode-text' },
            el('span', { class: 'episode-head' }, el('b', {}, `${e.n}. ${e.name}`), e.runtime && el('span', {}, duration(e.runtime))),
            el('span', { class: 'episode-about' }, e.synopsis)));
        return withDots(epBtn, { kind: 'episode', title: t, season: seasonNum, episode: e, at: idx }, this, { boxClass: 'episode-box' });
      }));
      this.fit();
    };
    const showSeason = async () => {
      const seasonNum = seasons[at].n;
      const eps = seasonCache.get(seasonNum) ?? null;
      paint(seasonNum, eps);
      if (eps || source.isDemo) return;
      const gen = this.gen;
      const res = await source.titleDetail(store.profileId, t.id, seasonNum);
      if (gen !== this.gen || !res.ok || !list.isConnected) return;
      seasonCache.set(seasonNum, res.data.episodes);
      if (this.season === seasonNum) {
        paint(seasonNum, res.data.episodes);
        if (this.wantEpisodes) this.scrollToEpisode();
      }
    };
    showSeason();
    return el('section', { class: 'block' }, el('div', { class: 'pills' }, pills), list);
  }

  play(t, s, e, from = null) {
    if (!source.can('play')) return;
    const route = playRoute(t, store.progress(t.id), s, e);
    play(this, from ? { ...route, from } : route);
  }

  // Before the loading screen.
  hush() { this.stage.rest(); }

  playScreen(route, snap) {
    this.player = new Player(route, snap?.player, this);
    this.titleId = route.id ?? null;
    this.el.append(this.player.el);
  }

  aboutScreen() {
    this.el.append(el('div', { class: 'desk-page' }, about(this.app).node), this.backButton());
  }

  historyScreen() {
    this.historyCtrl = createHistoryPage(this);
    this.scroller = el('div', { class: 'desk-page' }, this.historyCtrl.node);
    this.el.append(this.scroller, this.rail());
  }

  whyScreen(route) {
    this.whyCtrl = buildWhyPage(this.app, route);
    this.scroller = el('div', { class: 'why-wrap' }, this.whyCtrl.node);
    this.el.append(this.scroller);
  }

  // Takes off one layer inside this screen, if there is one.
  peel() { return backAsk(this) || closeLoading(this) || (this.player ? this.player.peel() : this.unsearch?.() ?? false); }

  // Keys --------------------------------------------------------------------

  key(name) {
    if (this.ask) { askKey(this, name); return true; }
    if (this.loading && name !== 'back') {
      if (this.loading.isWaiting && name === 'enter') return false; // the browser presses Back
      this.loading.key(name);
      return true;
    }
    if (this.player) {
      if (name === 'enter' && this.player.el.contains(document.activeElement)
        && !this.player.liveNumber?.isTyping && !this.player.liveListPanel?.isOpen) return false; // the browser presses it
      this.player.key(name);
      return true;
    }
    if (name === 'back') { this.app.back(); return true; }
    if (name === 'enter') return false; // the browser presses the focused button
    if (this.picks && (name === 'left' || name === 'right') && !this.el.querySelector('.rail')?.contains(document.activeElement)) { this.turnPick(name === 'right' ? 1 : -1); return true; }
    return this.step(name);
  }

  // Arrow keys move between the lines of buttons on the page, and each row remembers its place.
  step(dir) {
    const here = document.activeElement;
    const rail = this.el.querySelector('.rail');
    if (rail?.contains(here)) {
      if (dir === 'right') return this.focusLine(this.lines()[0]);
      const items = [...rail.querySelectorAll('.rail-item')];
      items[items.indexOf(here) + (dir === 'down' ? 1 : dir === 'up' ? -1 : 0)]?.focus();
      return true;
    }
    const lines = this.lines();
    const at = lines.findIndex((line) => line.contains(here));
    if (at < 0) return this.focusLine(lines[0]);
    const items = this.itemsOf(lines[at]);
    const i = items.indexOf(here);
    const wall = lines[at].matches('.stage-actions, .wall, .episodes, .face-grid, .live-grid, .people');
    if (dir === 'left' || dir === 'right') {
      const next = items[i + (dir === 'right' ? 1 : -1)];
      if (next) next.focus();
      else if (dir === 'left') rail?.querySelector('.rail-item.is-current, .rail-home')?.focus();
      return true;
    }
    if (wall) {
      const next = nearestInLine(items, here, dir);
      if (next) { next.focus(); return true; }
    }
    lines[at].dataset.at = i;
    if (dir === 'up' && at === 0) { this.el.querySelector('.search-input')?.focus(); return true; }
    if (dir === 'down' && at >= lines.length - 2 && this.homeRows && this.homeRendered < this.homeRows.length) {
      this.growHome();
      const nextLines = this.lines();
      return this.focusLine(nextLines[at + 1]);
    }
    return this.focusLine(lines[at + (dir === 'down' ? 1 : -1)]);
  }

  lines() { return [...this.el.querySelectorAll('.stage-actions, .search-words, .live-chips, .track, .wall, .live-grid, .people, .pills, .episodes, .live, .history-row, .me-top, .settings-line, .face-grid, .face-colours, .about-buttons')].filter((n) => n.offsetParent && !n.closest('.below') && this.itemsOf(n).length); }

  // The arrows pass over the dots of a card. Tab and the right button reach its menu.
  itemsOf(line) { return [...line.querySelectorAll('button')].filter((n) => !n.classList.contains('card-dots')); }

  focusLine(line) {
    if (!line) return true;
    const items = this.itemsOf(line);
    (items[Number(line.dataset.at ?? 0)] ?? items[0])?.focus();
    return true;
  }

  destroy() {
    this.reset();
    this.el.remove();
  }
}
