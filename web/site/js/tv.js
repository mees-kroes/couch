// The TV view: 1920 by 1080, arrows, Enter and Back.
import { about } from './about.js';
import { askKey, backAsk, closeAsk } from './ask.js';
import { codeField } from './connect.js';
import { attachContext, hasContext, openContext } from './context.js';
import { dislikeButton, setDislike } from './dislike.js';
import { bar, button, card, el, emptyCard, emptyRow, icon, paintCardTick, playButton, saveButton, watchLoad } from './dom.js';
import { ANIMALS, FACE_COLOURS } from './face.js';
import { facePicker } from './face-pick.js';
import { FocusGrid, ScreenFocus } from './focus.js';
import { createHistoryPage } from './history.js';
import { details, episodeDetails, episodeLead, glance, lead, pageLead } from './info.js';
import { tr } from './language.js';
import { nextEpisodePlace, playRoute, playTarget, title } from './library.js';
import { TvLiveView } from './live-view.js';
import { closeLoading, play } from './loading.js';
import { mePage } from './me.js';
import { Glider, TIME, enterPage, swapPage, tap } from './motion.js';
import { opening } from './opening.js';
import { Picks } from './pick.js';
import { Player } from './player.js';
import { buildRail } from './rail.js';
import { shownTracker } from './shown.js';
import { source } from './source.js';
import { Stage } from './stage.js';
import { store } from './store.js';
import { TvSearch } from './tv-search.js';
import { episodeCheck, isEpisodeWatched, toggleElsewhereTick, watchedButton } from './watched.js';
import { buildWhyPage } from './why.js';

const LOGO = { maxW: 600, maxH: 150, area: 53000 };
const ROWS_AHEAD = 3;
const VISIBLE = 1680; // from the first card to the right safe edge
const NOT_READY_MS = 10000; // 503 not_ready: try again every 10 seconds
const TITLE_NOT_READY_MAX = 3;
const FIRST_MORE_MS = 30000; // rest of a new profile's rows arrive ~30s later
const SIMILAR_POLL_MS = 3000; // is_similar_ready: false -> ask again after 3 seconds
const SIMILAR_POLL_MAX = 10;
const SEASON_DEBOUNCE_MS = 120;
const LEFT_BUDGET = 1.5; // wide-card units kept loaded to the left of focus
const RIGHT_BUDGET = 4.5; // wide-card units kept loaded to the right of focus (4 on screen + next)
const FACE_COLS = 8;

const rowSig = (row) => `${row.id}|${row.name}|${row.watching ? 1 : 0}|${row.elsewhere ? 1 : 0}|${row.items.map((t) => {
  const p = row.watching ? store.progress(t.id) : null;
  const c = t.chart ? `${t.chart.list}/${t.chart.country ?? ''}/${t.chart.rank ?? ''}` : '';
  return `${t.id}:${t.card ?? ''}:${t.logo ?? ''}:${c}:${p ? `${p.s ?? ''}/${p.e ?? ''}/${Math.round((p.at ?? 0) * 100)}` : ''}`;
}).join(',')}`;

// Pre-collects all lazy images in each card once at build time so load() does zero DOM queries on keypress.
const imgsOf = (els) => els.map((node) => [...node.querySelectorAll('img')].filter((img) => img.dataset.src));

// Computes which card indices in a row are on and immediately next to the screen around `col`.
function cardWindow(zone, col) {
  const n = zone.imgs.length;
  if (!n) return [0, -1];
  const left = Math.max(0, col - Math.ceil(LEFT_BUDGET));
  const right = Math.min(n - 1, col + Math.ceil(RIGHT_BUDGET));
  return [left, right];
}

const TV_ACTION_MAX_PX = 1180;

// Groups TV title action buttons into the lines they stand on. Only where nothing is laid out yet, their words say how wide they will be.
function groupActionLines(actions, maxPx = TV_ACTION_MAX_PX) {
  if (actions.length <= 1) return [actions];
  if (actions[0].offsetWidth > 0) {
    const lines = [];
    for (const b of actions) {
      const top = b.offsetTop ?? 0;
      const last = lines[lines.length - 1];
      if (!last || Math.abs(top - last.top) > 12) lines.push({ top, els: [b] });
      else last.els.push(b);
    }
    return lines.map((l) => l.els);
  }
  const lines = [[]];
  let width = 0;
  for (const b of actions) {
    const est = (b.textContent?.length ?? 0) * 17 + 112;
    const gap = lines[lines.length - 1].length ? 20 : 0;
    if (lines[lines.length - 1].length && width + gap + est > maxPx) {
      lines.push([b]);
      width = est;
    } else {
      lines[lines.length - 1].push(b);
      width += gap + est;
    }
  }
  return lines;
}

export class TvView {
  constructor(root, app) {
    this.app = app;
    this.el = el('div', { class: 'tv' });
    root.replaceChildren(this.el);
    this.stage = this.makeStage();
    this.glider = new Glider();
    this.gen = 0;
  }

  makeStage() { return new Stage({ onTrailer: this.app.onTrailer, may: () => this.app.trailersPlay, view: 'tv' }); }

  clearTimers() {
    for (const key of ['retryTimer', 'moreRowsTimer', 'similarTimer', 'seasonTimer', 'liveRefreshTimer']) {
      clearTimeout(this[key]);
      this[key] = null;
    }
    clearInterval(this.liveClockTimer);
    this.liveClockTimer = null;
  }

  reset() {
    this.gen += 1;
    this.search?.destroy();
    this.search = null;
    this.clearTimers();
    shownTracker.stopObserving();
    this.historyCtrl?.stop?.();
    this.historyCtrl = null;
    this.whyCtrl?.stop?.();
    this.whyCtrl = null;
    this.code?.stop?.();
    closeLoading(this, { force: true });
    closeAsk(this, { immediate: true });
    this.glider.clear();
    this.stage.clear();
    this.below?.clear();
    this.below = null;
    this.player?.destroy();
    this.liveView?.destroy();
    this.liveView = null;
    this.life?.stop();
    this.life = null;
    this.player = this.grid = this.rows = this.railEl = this.focusEl = null;
    this.main = this.mainText = this.season = this.titleId = this.code = this.lastChannel = this.heroPickId = null;
    this.railOpen = false;
    this.waiting = false;
    this.wantEpisodes = false;
    this.zones = [];
    this.railEls = [];
    this.rowRecords = new Map();
    this.homeRows = null;
    this.homeRendered = 0;
    this.frozenElsewhere = null;
    this.endSection = null;
    this.el.className = 'tv';
    this.el.replaceChildren();
  }

  opening() {
    this.reset();
    this.route = null;
    const { node, lines, life, first } = opening(this.app);
    this.life = life;
    this.el.append(node);
    this.zones = lines.map((els, i) => ({ id: `people-${i}`, els, length: els.length, grid: 'people', onFocus: (j) => life.wake(els[j]) }));
    this.grid = new FocusGrid(this.zones);
    const at = Math.max(0, lines.findIndex((line) => line.includes(first)));
    this.grid.goto(at, Math.max(0, lines[at].indexOf(first)));
    // Right at the end of a line goes on with the next one, and left goes back, so those two keys alone reach everybody.
    const edge = (dir) => {
      const row = this.grid.row + ({ right: 1, left: -1 }[dir] ?? 0);
      if (row === this.grid.row || !this.zones[row]) return false;
      this.grid.goto(row, dir === 'right' ? 0 : this.zones[row].length - 1);
      return true;
    };
    this.focus = new ScreenFocus(this.grid, { direct: true, edge });
    for (const zone of this.zones) this.wire(zone);
    this.paintRows();
  }

  // The household code. The eighth letter sends it.
  connecting() {
    this.reset();
    this.route = null;
    this.code = codeField(this.app, {
      onTrouble: (btn) => {
        if (!this.grid) return;
        const idx = this.zones.findIndex((z) => z.id === 'code-trouble');
        if (!btn) {
          if (idx >= 0) {
            this.zones.splice(idx, 1);
            if (this.grid.row >= this.zones.length) this.grid.goto(Math.max(0, this.zones.length - 1), 0);
            this.paintRows();
          }
          return;
        }
        if (idx >= 0) this.zones.splice(idx, 1);
        btn.addEventListener('click', () => { if (this.code?.field?.isOpen) this.code.field.close({ refocus: false }); }, true);
        this.add({ id: 'code-trouble', els: [btn], length: 1 });
      },
    });
    const { node, box } = this.code;
    this.el.append(node);
    this.zones = [{ id: 'code', els: [box], length: 1 }];
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, { direct: true });
    this.wire(this.zones[0]);
    this.paintRows();
    this.code.open();
  }

  show(route, snap, { quiet = false } = {}) {
    // A channel is there at once, like on any television: nothing fades, and a number somebody typed stays where it is.
    const isCut = route.name === 'search' || (route.name === 'play' && Boolean(route.channel));
    if (!quiet && !isCut) swapPage(this.el);
    this.reset();
    this.route = route;
    this[`${route.name}Screen`](route, snap);
    const body = route.name === 'search' ? this.el.querySelector('.search-menu') : this.el.querySelector('.rows-window, .live-window, .history-window, .why-wrap, .me, .face-pick, .about, .connect, .empty');
    if (!quiet) enterPage(body);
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

  snapshot() {
    const searchSnap = this.search ? this.search.snapshot() : null;
    const liveSnap = this.liveView ? this.liveView.snapshot() : null;
    return {
      player: this.player?.snapshot(),
      focus: this.player || !this.focus ? null : (searchSnap ? searchSnap.focus : liveSnap ? liveSnap.focus : this.focus.body.snapshot()),
      rows: this.zones.length,
      season: this.season,
      query: store.query,
      genre: store.genre,
      search: searchSnap?.search ?? null,
      live: liveSnap?.live ?? null,
      pick: store.me.pick,
      title: this.titleId,
      channel: liveSnap?.channel ?? this.lastChannel?.id ?? null,
    };
  }

  // Menu rail ---------------------------------------------------------------

  rail() {
    const { node, els, ids } = buildRail(this.app, { tabindex: '-1' });
    this.railEls = els;
    this.railIds = ids;
    this.railEl = node;
    return node;
  }

  // Left opens the menu on the current section (or Home on sub-pages).
  railFor(options) {
    const current = this.railIds.includes(this.app.section) ? this.app.section : (this.railIds[0] ?? 'home');
    return { rail: this.railIds, current, ...options };
  }

  toTop() {
    if (this.search) { this.search.toTop(); return; }
    if (this.liveView) { this.liveView.toTop(); return; }
    if (!this.focus || !this.grid) return;
    this.focus.open = false;
    this.grid.goto(this.grid.top, 0);
    this.paintRows({ now: true });
  }

  // Rows --------------------------------------------------------------------

  begin(options) {
    this.rows = el('div', { class: 'rows' });
    this.el.append(this.stage.el, el('div', { class: 'rows-window' }, this.rows), this.rail());
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, this.railFor(options));
  }

  // A screen that is only a line of buttons.
  simple(node, buttons, onFocus) {
    this.el.append(node);
    if (buttons.length) this.zones.push({ id: 'buttons', length: buttons.length, els: buttons, onFocus });
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, { direct: true });
    if (this.zones[0]) this.wire(this.zones[0]);
    this.paintRows();
  }

  // A mouse click in the preview puts focus where it landed, then does what Enter does.
  // On Chromium < 89 capture listeners on the target run after earlier bubble listeners, so guard against torn-down grids or open dialogs.
  wire(zone) {
    zone.els.forEach((node, i) => node.addEventListener('click', () => {
      if (!this.grid || this.ask || this.loading || this.player) return;
      const row = this.zones.indexOf(zone);
      if (row < 0) return;
      this.focus.open = false;
      this.grid.goto(row, i);
      this.repaint();
    }, true));
  }

  add(zone) {
    if (zone.length == null) zone.length = zone.els.length;
    this.grid.append(zone);
    this.wire(zone);
  }

  // The main button above the rows. It belongs to the title in the takeover, one press up from the first row.
  addMain(first) {
    this.main = playButton(first, { tabindex: '-1', onclick: () => this.play(this.lastCard.title, null, null, this.lastCard.from ?? null) });
    this.mainText = this.main.querySelector('span');
    this.add({ id: 'main', els: [this.main], now: true, view: () => this.lastCard });
    this.grid.top = 1;
  }

  // F: Hero picked by the recommender — opens on this title in the large picture with its buttons; one down goes to the rows.
  addHeroPick(t) {
    this.heroPickId = t.id;
    const canPlay = source.can('play');
    const actions = [
      canPlay
        ? playButton(t, { tabindex: '-1', onclick: () => this.play(t, null, null, { row: 'hero', at: 0 }) })
        : button(tr('watching.open'), null, { tabindex: '-1', onclick: () => this.app.go({ name: 'title', id: t.id }) }),
      source.can('save') && saveButton(t, { tabindex: '-1' }),
    ].filter(Boolean);
    this.add({
      id: 'hero-pick',
      els: actions,
      now: true,
      view: () => ({
        key: `hero-pick:${t.id}`,
        title: t,
        info: () => lead(t, LOGO),
        actions: () => actions,
        line: () => glance(t),
      }),
    });
    this.grid.top = 0;
  }

  // Rewrites only the text span of the one main button, so zero DOM is built on focus changes.
  mainFor(t) {
    if (!this.main) return playButton(t, { tabindex: '-1' });
    if (this.mainText) this.mainText.textContent = playTarget(t, store.progress(t.id)).label;
    return this.main;
  }

  cardView(t, from = null, { playable = true } = {}) {
    const canPlay = playable && source.can('play');
    return {
      key: `${playable ? 'card' : 'tick'}:${t.id}`,
      title: t,
      from,
      info: () => lead(t, LOGO),
      actions: canPlay ? () => [this.mainFor(t)] : null,
      line: () => glance(t),
    };
  }

  tickCard(row, t, node) {
    if (!this.frozenElsewhere) {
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

  homeTopOffset() {
    const first = this.zones[0]?.id;
    return first === 'main' || first === 'featured' || first === 'hero-pick' ? 1 : 0;
  }

  currentHomeRowIndex() {
    if (!this.homeRows || !this.grid) return 0;
    const zone = this.grid.zone;
    if (zone?.id === 'end') return this.homeRows.length;
    return Math.max(0, this.grid.row - this.homeTopOffset());
  }

  // Draws Home rows until ROWS_AHEAD below `dataRowIndex` so old TVs never build all 18 rows at open.
  ensureHomeRows(dataRowIndex) {
    if (!this.homeRows) return;
    const want = Math.min(this.homeRows.length, Math.max(0, dataRowIndex) + ROWS_AHEAD + 1);
    while (this.homeRendered < want) {
      this.addRow(this.homeRows[this.homeRendered++]);
    }
    if (this.homeRendered >= this.homeRows.length && !this.endSection) {
      this.addEndRow();
    }
  }

  buildRow(row) {
    // Something half watched plays at once (when playing is available). Anything else opens its page; `which_liked` ticks.
    const canPlay = source.can('play');
    const rowKey = row.key || row.id;
    const removable = Boolean(row.removable || row.watching);
    const elsewhere = Boolean(row.elsewhere);
    const els = row.items.map((t, i) => {
      const node = card(t, {
        lazy: false,
        watching: row.watching,
        soon: Boolean(row.soon),
        tick: elsewhere,
        ticked: elsewhere && store.isTitleWatched(t.id),
        'data-shown-id': t.id,
        'data-shown-row': rowKey,
        'data-shown-at': String(i),
        tabindex: '-1',
        onclick: () => (elsewhere
          ? this.tickCard(row, t, node)
          : row.watching && canPlay ? this.play(t, null, null, { row: rowKey, at: i }) : this.app.go({ name: 'title', id: t.id })),
      });
      return attachContext(node, { kind: 'title', title: t, rowId: rowKey, at: i, removable, openFirst: elsewhere });
    });
    const track = el('div', { class: 'track' }, els);
    const section = el('section', { class: 'row', 'data-row': row.id }, row.name && el('h2', {}, row.name), track);
    const views = row.items.map((t, i) => this.cardView(t, { row: rowKey, at: i }, { playable: !elsewhere }));
    const zone = {
      id: row.id,
      rowKey,
      elsewhere,
      grid: row.grid,
      place: (i) => els[i].offsetLeft + els[i].offsetWidth / 2,
      els,
      imgs: imgsOf(els),
      hasLoaded: false,
      track,
      anchor: section,
      cards: true,
      length: els.length,
      view: (i) => views[i],
    };
    return { section, zone, sig: rowSig(row) };
  }

  addRow(row) {
    const built = this.buildRow(row);
    this.rows.append(built.section);
    this.rowRecords.set(row.id, built);
    this.add(built.zone);
    return built;
  }

  addEndRow() {
    const top = button(tr('row.top'), null, { tabindex: '-1', onclick: () => { this.grid.goto(this.grid.top, 0); this.paintRows(); } });
    const section = el('section', { class: 'row row-end' }, el('h2', {}, tr('row.end')), el('div', { class: 'track' }, top));
    this.endSection = section;
    this.rows.append(section);
    const zone = { id: 'end', els: [top], anchor: section };
    this.add(zone);
    return zone;
  }

  finish(snap) {
    this.grid.goto(this.grid.top);
    this.grid.restore(snap?.focus);
    // Coming back to the main button: its title is the one in the first row.
    if (this.main && this.zones[1]?.view) this.lastCard = this.zones[1].view(this.grid.colOf(this.zones[1].id));
    for (const zone of this.zones) if (zone.track && (zone.length || zone.els.length)) this.slide(zone, this.grid.colOf(zone.id) ?? 0);
    this.paintRows({ now: true });
  }

  paintRows({ now = false } = {}) {
    if (!this.focus) return;
    const { open, at } = this.focus;
    const { zone, col } = this.grid;
    this.railOpen = open;
    this.railEl?.classList.toggle('is-open', open);
    const targetEl = open ? this.railEls[at] : (zone?.elAt ? zone.elAt(col) : zone?.els?.[col] ?? null);
    this.mark(targetEl);
    if (open || !zone) return;
    if (this.homeRows) this.ensureHomeRows(this.currentHomeRowIndex());
    zone.onFocus?.(col);
    if (zone.track && (zone.length || zone.els.length)) this.slide(zone, col);
    if (zone.anchor && this.rows?.firstElementChild) this.lift(this.rows, zone.anchor, this.rows.firstElementChild);
    else if (this.rows) this.rows.style.transform = 'translate3d(0,0,0)';
    const view = zone.view?.(col);
    if (view) {
      if (zone.cards && !zone.elsewhere) this.lastCard = view;
      if (zone.channels) this.lastChannel = view.channel;
      this.titleId = view.title?.id ?? null;
      this.stage.show(view, { now: now || zone.now });
      // The big button only now stands on the screen: a focus given before that went nowhere.
      if (targetEl && document.activeElement !== targetEl) targetEl.focus({ preventScroll: true });
    }
    this.load();
  }

  mark(node) {
    this.focusEl?.classList.remove('is-focus');
    this.focusEl = node ?? null;
    node?.classList.add('is-focus');
    this.glider.move(node, { duration: TIME.glideTv });
    if (node && !(node.classList.contains('is-open') && node.contains(document.activeElement))) {
      node.focus({ preventScroll: true });
    }
  }

  // Moves a block up until `node` stands where `first` was.
  lift(block, node, first) {
    block.style.transform = `translate3d(0,${first.offsetTop - node.offsetTop}px,0)`;
  }

  slide(zone, col) {
    const last = zone.els[zone.els.length - 1];
    if (!last || !zone.els[col]) return;
    const furthest = Math.max(0, last.offsetLeft + last.offsetWidth - VISIBLE);
    zone.track.style.transform = `translate3d(${-Math.min(zone.els[col].offsetLeft, furthest)}px,0,0)`;
  }

  // TV speed: pictures only for cards on and immediately next to the screen, never all rows.
  load() {
    const here = this.grid.row;
    const onStage = here === 0 && (this.zones[0]?.id === 'main' || this.zones[0]?.id === 'featured' || this.zones[0]?.id === 'hero-pick');
    // While the remote is on the buttons (or the seasons) above them, the first rows with pictures are on the screen already.
    const first = this.zones.findIndex((zone) => zone.imgs?.length);
    const isAbove = here < first;
    const minRow = isAbove ? first : Math.max(0, here - 1);
    const maxRow = isAbove ? first + 1 : here + 1;

    for (let row = 0; row < this.zones.length; row++) {
      const zone = this.zones[row];
      if (!zone.imgs?.length) continue;
      if (row < minRow - 1 || row > maxRow + 1) {
        if (!zone.hasLoaded) continue;
        for (const group of zone.imgs) for (const img of group) if (img.hasAttribute('src')) { img.classList.remove('is-loaded'); img.removeAttribute('src'); }
        zone.hasLoaded = false;
        continue;
      }
      if (row < minRow || row > maxRow) continue;
      const col = this.grid.colOf(zone.id) ?? 0;
      const [left, right] = cardWindow(zone, col);
      let loadedAny = false;
      for (let i = 0; i < zone.imgs.length; i++) {
        const group = zone.imgs[i];
        if (i >= left && i <= right) {
          for (const img of group) {
            if (!img.hasAttribute('src')) {
              img.src = img.dataset.src;
              if (img.complete && img.naturalWidth > 0) img.classList.add('is-loaded');
            }
            loadedAny = true;
          }
        } else if (i < left - 2 || i > right + 2) {
          for (const img of group) if (img.hasAttribute('src')) { img.classList.remove('is-loaded'); img.removeAttribute('src'); }
        } else if (group.some((img) => img.hasAttribute('src'))) {
          loadedAny = true;
        }
      }
      zone.hasLoaded = loadedAny;
    }
    this.reportVisibleTv(here, onStage);
  }

  // G: reports cards currently whole in the TV window so shownTracker counts a full visible second.
  reportVisibleTv(here, onStage) {
    if (source.isDemo || !source.can('shown') || !this.zones.length) return;
    const firstRow = onStage ? 1 : here;
    const visible = [];
    for (let r = firstRow; r <= Math.min(this.zones.length - 1, firstRow + 1); r++) {
      const z = this.zones[r];
      if (!z?.cards || !z.rowKey || !z.els?.length) continue;
      const col = this.grid.colOf(z.id) ?? 0;
      const start = Math.max(0, Math.min(col, Math.max(0, z.els.length - 4)));
      const end = Math.min(z.els.length - 1, start + 3);
      for (let i = start; i <= end; i++) {
        const id = z.els[i]?.dataset?.id;
        if (id) visible.push({ row: z.rowKey, at: i, id });
      }
    }
    shownTracker.observeTv(store.profileId, visible);
  }

  // Calm empty cards while a new profile's page is not ready yet.
  renderEmptyCards(count = 3) {
    this.waiting = true;
    this.rows.replaceChildren(...Array.from({ length: count }, () => emptyRow(5)));
    this.paintRows({ now: true });
  }

  // Screens -----------------------------------------------------------------

  homeScreen(route, snap) {
    const profileId = store.profileId;
    const cached = source.cachedHome(profileId);
    if (cached && cached.rows.length) {
      if (!source.isDemo) store.syncHomeProgress(profileId, cached);
      this.renderHome(cached, snap);
    } else {
      this.begin();
      this.renderEmptyCards(3);
    }
    if (!source.isDemo) this.renewHome(profileId, snap, this.gen);
  }

  renderHome(data, snap) {
    this.waiting = false;
    this.heroPickId = null;
    const rows = data.rows;
    const pickHero = data.hero?.from === 'pick' ? data.hero.title : null;
    const hasContinue = rows.some((r) => r.watching);
    const fresh = !pickHero && !hasContinue && data.featured?.length > 0;
    const wantMain = !pickHero && !fresh && source.can('play') && Boolean(rows[0]?.items[0]) && !rows[0].elsewhere;
    this.begin({ edge: (dir) => fresh && this.turnSet(dir) });
    if (pickHero) this.addHeroPick(pickHero);
    else if (fresh) this.addFeatured(data.featured, snap);
    else if (wantMain) this.addMain(rows[0].items[0]);
    this.homeRows = rows;
    this.homeRendered = 0;
    this.endSection = null;
    let targetDataRow = 0;
    if (snap?.focus) {
      if (snap.focus.zone === 'end') {
        targetDataRow = rows.length;
      } else if (snap.focus.zone) {
        const idx = rows.findIndex((r) => r.id === snap.focus.zone);
        if (idx >= 0) targetDataRow = idx;
      } else if (Number.isInteger(snap.focus.row)) {
        targetDataRow = Math.max(0, snap.focus.row - this.homeTopOffset());
      }
    }
    this.ensureHomeRows(targetDataRow);
    this.finish(snap);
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
      // Transition calmly from empty placeholder cards to real rows.
      this.zones = [];
      this.rowRecords.clear();
      this.el.replaceChildren();
      this.stage.clear();
      this.renderHome(res.data, snap);
      if (afterNotReady) {
        // A brand-new profile gets the rest of its rows about half a minute later.
        this.moreRowsTimer = setTimeout(() => this.renewHome(profileId, null, gen), FIRST_MORE_MS);
      }
      return;
    }
    this.patchHome(res.data);
    this.app.onHomeReady?.(profileId, res.data);
  }

  // Updates Home rows after background renewal without moving what is under focus.
  patchHome(data) {
    if (this.ask || this.loading) return;
    const nextRows = this.mergeFrozenElsewhere(data.rows);
    const nextPickHero = data.hero?.from === 'pick' ? data.hero.title : null;
    const hasContinue = nextRows.some((r) => r.watching);
    const nextFresh = !nextPickHero && !hasContinue && data.featured?.length > 0;
    const hadPickHero = this.zones[0]?.id === 'hero-pick';
    const hadFeatured = this.zones[0]?.id === 'featured';
    const hadMain = this.zones[0]?.id === 'main';
    const wantMain = !nextPickHero && !nextFresh && source.can('play') && Boolean(nextRows[0]?.items[0]) && !nextRows[0].elsewhere;
    const sameTop = hadPickHero === Boolean(nextPickHero)
      && (!nextPickHero || this.heroPickId === nextPickHero.id)
      && hadFeatured === nextFresh && hadMain === wantMain
      && (!nextFresh || (this.set?.map((t) => t.id).join(',') === data.featured.map((t) => t.id).join(',')));

    const curZone = this.grid.zone;
    const curZoneId = curZone?.id;
    const curCol = curZone ? (this.grid.col ?? 0) : 0;
    const curTitleId = curZone?.cards ? curZone.els[curCol]?.dataset.id
      : curZoneId === 'featured' ? this.set?.[this.season]?.id : this.lastCard?.title?.id;

    let nextDataIdx = 0;
    if (curZoneId === 'end') {
      nextDataIdx = nextRows.length;
    } else if (curZone?.cards) {
      const byId = nextRows.findIndex((r) => r.id === curZoneId);
      if (byId >= 0) nextDataIdx = byId;
      else if (curTitleId) {
        const byTitle = nextRows.findIndex((r) => r.items.some((t) => t.id === curTitleId));
        if (byTitle >= 0) nextDataIdx = byTitle;
      }
    }
    const wantRendered = curZoneId === 'end'
      ? nextRows.length
      : Math.min(nextRows.length, Math.max(this.homeRendered, nextDataIdx + ROWS_AHEAD + 1));
    const renderedNext = nextRows.slice(0, wantRendered);
    const wantEnd = wantRendered >= nextRows.length;

    const oldCardZones = this.zones.filter((z) => z.cards);
    const nextSigs = renderedNext.map(rowSig);

    // Fast path 1: visible rendered rows are unchanged -> keep DOM untouched, remember updated full list.
    if (sameTop && oldCardZones.length === renderedNext.length && wantEnd === Boolean(this.endSection)
      && oldCardZones.every((z, i) => z.id === renderedNext[i].id && this.rowRecords.get(z.id)?.sig === nextSigs[i])) {
      this.homeRows = nextRows;
      this.syncTickCards();
      return;
    }

    // Fast path 2: existing rendered rows are untouched and only deeper rows arrived.
    if (sameTop && renderedNext.length >= oldCardZones.length
      && oldCardZones.every((z, i) => z.id === renderedNext[i].id && this.rowRecords.get(z.id)?.sig === nextSigs[i])) {
      this.homeRows = nextRows;
      if (!wantEnd && this.endSection) {
        this.endSection.remove();
        this.endSection = null;
        const endIdx = this.zones.findIndex((z) => z.id === 'end');
        if (endIdx >= 0) {
          this.zones.splice(endIdx, 1);
          this.grid.cols.delete('end');
        }
      }
      const endIndex = this.zones.findIndex((z) => z.id === 'end');
      const insertAt = endIndex >= 0 ? endIndex : this.zones.length;
      const added = renderedNext.slice(oldCardZones.length).map((row) => this.buildRow(row));
      added.forEach((built, i) => {
        if (this.endSection) this.endSection.before(built.section);
        else this.rows.append(built.section);
        this.rowRecords.set(built.zone.id, built);
        this.zones.splice(insertAt + i, 0, built.zone);
        this.grid.cols.set(built.zone.id, 0);
        this.wire(built.zone);
      });
      this.homeRendered = renderedNext.length;
      if (wantEnd && !this.endSection) this.addEndRow();
      this.syncTickCards();
      this.load();
      return;
    }

    // General patch: preserve focus on the exact title and zone, reuse unchanged row DOM nodes.
    const wasRailOpen = this.focus.open;
    const railAt = this.focus.at;
    const savedCols = new Map(this.grid.cols);
    const oldRecords = new Map(this.rowRecords);

    this.zones = [];
    this.rowRecords.clear();
    this.main = this.mainText = this.heroPickId = null;
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, this.railFor({ edge: (dir) => nextFresh && this.turnSet(dir) }));

    if (nextPickHero) {
      this.addHeroPick(nextPickHero);
    } else if (nextFresh) {
      const keepSeason = Math.max(0, data.featured.findIndex((t) => t.id === curTitleId));
      this.addFeatured(data.featured, { season: keepSeason });
    } else if (wantMain) {
      this.addMain(nextRows[0].items[0]);
    }

    const sections = [];
    renderedNext.forEach((row, i) => {
      const prev = oldRecords.get(row.id);
      if (prev && prev.sig === nextSigs[i]) {
        this.rowRecords.set(row.id, prev);
        this.zones.push(prev.zone);
        this.grid.cols.set(prev.zone.id, savedCols.get(row.id) ?? 0);
        sections.push(prev.section);
      } else {
        const built = this.buildRow(row);
        this.rowRecords.set(row.id, built);
        this.add(built.zone);
        sections.push(built.section);
      }
    });
    this.homeRows = nextRows;
    this.homeRendered = renderedNext.length;
    if (wantEnd) {
      if (this.endSection) {
        sections.push(this.endSection);
        this.rows.replaceChildren(...sections);
        const endBtn = this.endSection.querySelector('button');
        if (endBtn) this.add({ id: 'end', els: [endBtn], anchor: this.endSection });
      } else {
        this.rows.replaceChildren(...sections);
        this.addEndRow();
      }
    } else {
      this.endSection = null;
      this.rows.replaceChildren(...sections);
    }

    for (const [id, col] of savedCols) {
      const z = this.zones.find((x) => x.id === id);
      if (z && z.length) this.grid.cols.set(id, this.grid.clamp(z, col));
    }

    // Locate the exact item under focus before the refresh.
    let targetRow = this.zones.findIndex((z) => z.id === curZoneId);
    let targetCol = curCol;
    if (targetRow >= 0 && this.zones[targetRow].cards && curTitleId) {
      const atTitle = this.zones[targetRow].els.findIndex((n) => n.dataset.id === curTitleId);
      if (atTitle >= 0) targetCol = atTitle;
    } else if (targetRow < 0 && curTitleId) {
      for (let r = 0; r < this.zones.length; r++) {
        if (!this.zones[r].cards) continue;
        const atTitle = this.zones[r].els.findIndex((n) => n.dataset.id === curTitleId);
        if (atTitle >= 0) { targetRow = r; targetCol = atTitle; break; }
      }
    }
    if (targetRow < 0) { targetRow = this.grid.top; targetCol = 0; }
    this.grid.goto(targetRow, targetCol);
    this.focus.open = wasRailOpen;
    this.focus.at = railAt;
    for (const z of this.zones) if (z.track && z.els.length) this.slide(z, this.grid.colOf(z.id) ?? 0);
    this.syncTickCards();
    this.paintRows({ now: true });
  }

  // Nothing in progress: the takeover starts on the featured set, and left and right turn it.
  addFeatured(set, snap) {
    this.set = set;
    this.season = Math.max(0, Math.min(set.length - 1, snap?.season ?? 0));
    const now = () => this.set[this.season];
    const canPlay = source.can('play');
    const action = canPlay
      ? playButton(now(), { tabindex: '-1', onclick: () => this.play(now(), null, null, { row: 'hero', at: this.season }) })
      : button(tr('watching.open'), null, { tabindex: '-1', onclick: () => this.app.go({ name: 'title', id: now().id }) });
    const actionText = action.querySelector('span');
    this.add({
      id: 'featured',
      els: [action],
      now: true,
      view: () => {
        const t = now();
        return {
          key: `set:${t.id}`,
          title: t,
          info: () => lead(t, LOGO),
          actions: () => {
            if (canPlay && actionText) actionText.textContent = playTarget(t, store.progress(t.id)).label;
            return [action];
          },
          line: () => glance(t),
          dots: { count: set.length, at: this.season },
        };
      },
    });
  }

  turnSet(dir) {
    if (this.grid.zone?.id !== 'featured') return false;
    const next = this.season + ({ left: -1, right: 1 }[dir] ?? 0);
    if (next === this.season || !this.set[next]) return false;
    this.season = next;
    this.grid.goto(0, 0);
    return true;
  }

  savedScreen(route, snap) {
    const profileId = store.profileId;
    const cached = source.cachedSaved(profileId);
    if (cached) {
      this.renderSaved(cached, snap);
    } else {
      this.begin();
      this.renderEmptyCards(2);
    }
    if (!source.isDemo) this.renewSaved(profileId, snap, this.gen);
  }

  renderSaved(data, snap) {
    this.waiting = false;
    this.begin();
    const rows = data.rows ?? [];
    if (rows.length) {
      if (source.can('play')) this.addMain(rows[0].items[0]);
      rows.forEach((row) => this.addRow(row));
      this.finish(snap);
      return;
    }
    const pick = button(tr('menu.pick'), 'pick', { tabindex: '-1', onclick: () => this.app.open('pick') });
    this.el.append(el('div', { class: 'empty' }, el('h1', {}, tr('menu.saved')), el('p', {}, tr('saved.empty')), pick));
    this.add({ id: 'empty', els: [pick] });
    this.paintRows();
  }

  async renewSaved(profileId, snap, gen) {
    const res = await source.saved(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewSaved(profileId, snap, gen), NOT_READY_MS);
      return;
    }
    if (!res.ok) return;
    const nextRows = res.data.rows ?? [];
    const oldCardZones = this.zones.filter((z) => z.cards);
    const nextSigs = nextRows.map(rowSig);
    if (!this.waiting && oldCardZones.length === nextRows.length && oldCardZones.every((z, i) => this.rowRecords.get(z.id)?.sig === nextSigs[i])) {
      return;
    }
    const curZoneId = this.grid?.zone?.id;
    const curCol = this.grid?.zone ? (this.grid.col ?? 0) : 0;
    const curTitleId = this.grid?.zone?.cards ? this.grid.zone.els[curCol]?.dataset.id : null;
    const savedSnap = this.waiting ? snap : this.snapshot();
    this.zones = [];
    this.rowRecords.clear();
    this.el.replaceChildren();
    this.stage.clear();
    this.renderSaved(res.data, savedSnap);
    if (curTitleId && curZoneId) {
      const r = this.zones.findIndex((z) => z.id === curZoneId);
      if (r >= 0) {
        const c = this.zones[r].els.findIndex((n) => n.dataset.id === curTitleId);
        if (c >= 0) { this.grid.goto(r, c); this.paintRows({ now: true }); }
      }
    }
  }

  // One title, large. OK plays it (in demo) or opens it, right shows another, left the one before.
  pickScreen() {
    const profileId = store.profileId;
    this.el.classList.add('is-pick');
    const cached = source.cachedPick(profileId);
    if (cached) {
      this.renderPick(cached.picks);
    } else {
      this.waiting = true;
      this.begin({ direct: true });
      this.rows.parentNode.remove();
      this.paintRows({ now: true });
    }
    if (!source.isDemo) this.renewPick(profileId, this.gen);
  }

  renderPick(items) {
    this.waiting = false;
    this.picks = new Picks(this.app.here.snap?.pick, items);
    this.zones = [];
    this.el.replaceChildren();
    if (!this.picks.title) {
      this.begin({ direct: true });
      this.rows.parentNode.remove();
      this.el.append(el('div', { class: 'empty' }, el('h1', {}, tr('menu.pick')), el('p', {}, tr('pick.empty'))));
      this.paintRows({ now: true });
      return;
    }
    const picks = this.picks;
    const canPlay = source.can('play');
    const canDislike = source.can('dislike');
    this.begin({ direct: true, edge: (dir) => (dir === 'right' && picks.turn(1)) || (dir === 'left' && picks.turn(-1)) });
    this.rows.parentNode.remove();
    const primary = canPlay
      ? playButton(picks.title, { tabindex: '-1', onclick: () => this.play(picks.title, null, null, { row: 'pick', at: 0 }) })
      : button(tr('watching.open'), null, { tabindex: '-1', onclick: () => this.app.go({ name: 'title', id: picks.title.id }) });
    const primaryText = primary.querySelector('span');
    const other = button(tr('pick.other'), 'next', { class: 'btn-text pick-other', tabindex: '-1', onclick: () => { picks.turn(1); this.paintRows(); } });
    const refreshAfterPickChange = () => {
      if (this.picks !== picks) return;
      if (!picks.title) {
        this.renderPick([]);
        return;
      }
      if (!this.zones.some((z) => z.id === 'pick')) {
        this.renderPick(picks.list);
        return;
      }
      this.grid.goto(0, 0);
      this.paintRows({ now: true });
    };
    const dislikeBtn = canDislike ? button(tr('ctx.dislike'), 'dislike', {
      class: 'btn-text pick-dislike',
      tabindex: '-1',
      onclick: () => {
        const t = picks.title;
        if (!t) return;
        const removed = picks.remove(t.id);
        refreshAfterPickChange();
        setDislike(this.app, t, true, {
          keepInPlace: true,
          showUndo: true,
          onUndo: () => {
            setDislike(this.app, t, false, { keepInPlace: true });
            if (this.picks === picks && removed) {
              picks.restore(removed.title, removed.at);
              refreshAfterPickChange();
            }
          },
          onRollback: () => {
            if (this.picks === picks && removed) {
              picks.restore(removed.title, removed.at);
              refreshAfterPickChange();
            }
          },
        });
      },
    }) : null;
    const pickView = () => {
      const t = picks.title;
      return {
        key: `pick:${t.id}`,
        title: t,
        pick: true,
        info: () => lead(t, LOGO),
        line: () => glance(t),
        actions: () => {
          if (canPlay && primaryText) primaryText.textContent = playTarget(t, store.progress(t.id)).label;
          return [primary, other, dislikeBtn].filter(Boolean);
        },
      };
    };
    this.add({ id: 'pick', els: [primary], now: true, view: pickView });
    if (dislikeBtn) this.add({ id: 'pick-dislike', els: [dislikeBtn], now: true, view: pickView });
    this.paintRows({ now: true });
  }

  async renewPick(profileId, gen) {
    const res = await source.pick(profileId);
    if (gen !== this.gen) return;
    if (res.notReady) {
      this.retryTimer = setTimeout(() => this.renewPick(profileId, gen), NOT_READY_MS);
      return;
    }
    if (!res.ok) return;
    if (this.waiting || !this.picks?.title) {
      this.renderPick(res.data.picks);
    } else {
      this.picks.merge(res.data.picks);
    }
  }

  // The page of whoever is watching, with their settings on it.
  settingsScreen(route, snap) {
    const { node, lines, startCol, life } = mePage(this.app);
    this.life = life;
    this.el.append(node, this.rail());
    this.zones = lines.map((els, i) => ({ id: `line-${i}`, els, length: els.length, start: i === 0 ? startCol : 0 }));
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, this.railFor({ direct: true }));
    this.zones.forEach((z) => this.wire(z));
    this.grid.restore(snap?.focus);
    this.paintRows();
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
      const savedSnap = this.snapshot();
      this.life?.stop();
      this.el.replaceChildren();
      this.zones = [];
      const { node, lines, startCol, life } = mePage(this.app);
      this.life = life;
      this.el.append(node, this.rail());
      this.zones = lines.map((els, i) => ({ id: `line-${i}`, els, length: els.length, start: i === 0 ? startCol : 0 }));
      this.grid = new FocusGrid(this.zones);
      this.focus = new ScreenFocus(this.grid, this.railFor({ direct: true }));
      this.zones.forEach((z) => this.wire(z));
      this.grid.restore(savedSnap.focus);
      this.paintRows();
    }
  }

  // Profile picture editor — large moving face above, all animals in a grid, 8 colours below.
  faceScreen(route, snap) {
    const editor = facePicker(this.app, { tv: true });
    this.life = editor.life;
    this.el.append(editor.node, this.rail());
    const rows = editor.animalRows(FACE_COLS);
    this.zones = [
      ...rows.map((els, r) => ({
        id: `face-${r}`,
        els,
        length: els.length,
        grid: 'faces',
        onFocus: (c) => editor.previewAnimal(ANIMALS[r * FACE_COLS + c]),
      })),
      {
        id: 'face-colours',
        els: editor.colourButtons,
        length: editor.colourButtons.length,
        grid: 'faces',
        onFocus: (c) => editor.previewColour(FACE_COLOURS[c]),
      },
    ];
    const startRow = Math.floor(editor.startIndex / FACE_COLS);
    const startCol = editor.startIndex % FACE_COLS;
    this.grid = new FocusGrid(this.zones, startRow);
    this.grid.cols.set(`face-${startRow}`, startCol);
    this.focus = new ScreenFocus(this.grid, this.railFor({ direct: true }));
    this.zones.forEach((z) => this.wire(z));
    this.grid.restore(snap?.focus);
    this.paintRows();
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
        this.begin({ direct: true });
        this.renderEmptyCards(2);
      }
    }
    if (!source.isDemo) this.renewTitle(profileId, id, wantSeason, snap, this.gen);
  }

  renderTitle(detail, snap, { partial = false } = {}) {
    this.waiting = false;
    const t = detail.title;
    const id = t.id;
    const progress = store.progress(id);
    this.begin({ direct: true });
    this.el.classList.add('is-title');
    const actions = [
      source.can('play') && playButton(t, { named: true, tabindex: '-1', onclick: () => this.play(t, null, null, { row: 'title', at: 0 }) }),
      source.can('save') && saveButton(t, { tabindex: '-1' }),
      source.can('dislike') && dislikeButton(t, this.app, { tabindex: '-1' }),
      source.can('watched') && watchedButton(t, this.app, { tabindex: '-1' }),
    ].filter(Boolean);
    if (!actions.length) {
      actions.push(button(tr('back'), 'back', { tabindex: '-1', onclick: () => this.app.back() }));
    }
    const page = {
      key: `page:${id}`,
      title: t,
      info: () => pageLead(t, LOGO),
      actions: () => actions,
      more: () => details(t),
    };
    this.titlePage = page;
    this.stage.show(page, { now: true });
    const actionLines = groupActionLines(actions);
    this.el.classList.toggle('has-two-action-lines', actionLines.length > 1);
    actionLines.forEach((els, idx) => {
      this.add({ id: idx === 0 ? 'actions' : `actions-${idx + 1}`, els, grid: 'actions', now: true, view: () => page });
    });
    if (t.kind === 'series' && detail.seasons?.length) this.addEpisodes(t, detail, progress, snap, page);
    else if (partial && t.kind === 'series') this.rows.append(emptyRow(5));
    if (detail.similar?.length) {
      this.addRow({ id: 'more', name: tr('row.similar'), items: detail.similar });
    } else if (partial || detail.isSimilarReady === false) {
      this.similarEmpty = emptyRow(5);
      this.rows.append(this.similarEmpty);
    }
    if (progress && source.can('unwatch')) this.addRemove(id, page);
    this.finish(snap);
    if (this.wantEpisodes) {
      const epRow = this.zones.findIndex((z) => z.id === 'episodes');
      if (epRow >= 0 && this.zones[epRow].els.length) {
        const epCol = this.zones[epRow].start ?? 0;
        this.wantEpisodes = false;
        this.grid.goto(epRow, epCol);
        this.slide(this.zones[epRow], epCol);
        this.paintRows({ now: true });
      }
    }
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
      // Remembered title no longer exists after a service update -> drop stale cache and leave quietly.
      source.dropStaleTitle(profileId, id);
      if (this.app.stack.length > 1) this.app.back();
      else this.app.open('home');
      return;
    }
    if (!res.ok) return;
    store.syncTitleDetail(profileId, res.data, { isFresh: true });
    this.patchTitle(res.data, snap);
    if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, 0);
  }

  // Updates title details/episodes/similar without moving focus off the user's current control.
  patchTitle(detail, initialSnap) {
    if (this.ask || this.loading) return;
    const wasWaiting = this.waiting;
    const hadWantEpisodes = this.wantEpisodes;
    const curZoneId = this.grid?.zone?.id;
    const curCol = this.grid?.zone ? (this.grid.col ?? 0) : 0;
    const curTitleId = this.grid?.zone?.cards ? this.grid.zone.els[curCol]?.dataset.id : null;
    const wasRailOpen = this.focus?.open ?? false;
    const railAt = this.focus?.at ?? 0;
    const savedSnap = wasWaiting ? initialSnap : this.snapshot();

    this.zones = [];
    this.rowRecords.clear();
    this.similarEmpty = null;
    this.el.replaceChildren();
    this.stage.clear();
    this.renderTitle(detail, savedSnap);

    const landedOnEpisodes = hadWantEpisodes && !this.wantEpisodes;
    if (curZoneId && !wasWaiting && !landedOnEpisodes) {
      const r = this.zones.findIndex((z) => z.id === curZoneId);
      if (r >= 0) {
        let c = Math.min(curCol, this.zones[r].length - 1);
        if (this.zones[r].cards && curTitleId) {
          const idx = this.zones[r].els.findIndex((n) => n.dataset.id === curTitleId);
          if (idx >= 0) c = idx;
        }
        this.grid.goto(r, Math.max(0, c));
      }
      this.focus.open = wasRailOpen;
      this.focus.at = railAt;
      this.paintRows({ now: true });
    }
  }

  pollSimilar(profileId, id, gen, attempt) {
    if (attempt >= SIMILAR_POLL_MAX) return;
    this.similarTimer = setTimeout(async () => {
      if (gen !== this.gen) return;
      const res = await source.titleDetail(profileId, id, this.season);
      if (gen !== this.gen || !res.ok) return;
      const items = res.data.similar ?? [];
      const existing = this.zones.find((z) => z.id === 'more');
      const nextIds = items.map((t) => t.id).join(',');
      const prevIds = existing?.els.map((n) => n.dataset.id).join(',') ?? '';
      if (items.length && nextIds !== prevIds) {
        this.similarEmpty?.remove();
        this.similarEmpty = null;
        if (existing) {
          const built = this.buildRow({ id: 'more', name: tr('row.similar'), items });
          const idx = this.zones.indexOf(existing);
          const curCol = this.grid.colOf('more') ?? 0;
          const curId = existing.els[curCol]?.dataset.id;
          existing.anchor.replaceWith ? existing.anchor.replaceWith(built.section) : (existing.anchor.after(built.section), existing.anchor.remove());
          this.zones[idx] = built.zone;
          this.wire(built.zone);
          const newCol = curId ? Math.max(0, built.zone.els.findIndex((n) => n.dataset.id === curId)) : Math.min(curCol, built.zone.length - 1);
          this.grid.cols.set('more', newCol);
          if (this.grid.row === idx) this.paintRows({ now: true });
          else this.load();
        } else {
          this.addRow({ id: 'more', name: tr('row.similar'), items });
          this.load();
        }
      } else if (res.data.isSimilarReady && !items.length) {
        this.similarEmpty?.remove();
        this.similarEmpty = null;
      }
      if (!res.data.isSimilarReady) this.pollSimilar(profileId, id, gen, attempt + 1);
    }, SIMILAR_POLL_MS);
  }

  // Quiet, at the very end. It stands under the last row, so that row stays where it is.
  addRemove(id, page) {
    const remove = button(tr('watching.remove'), null, { class: 'btn-text', tabindex: '-1', onclick: () => { this.grid.goto(0, 0); this.app.unwatch(id); } });
    const { anchor } = this.zones[this.zones.length - 1];
    this.rows.append(el('section', { class: 'row row-low' }, remove));
    this.add({ id: 'remove', els: [remove], anchor, view: () => page });
  }

  addEpisodes(t, detail, progress, snap, page) {
    const seasons = detail.seasons;
    const seasonCache = new Map();
    for (const s of seasons) if (Array.isArray(s.episodes)) seasonCache.set(s.n, s.episodes);
    if (detail.season && detail.episodes?.length) seasonCache.set(detail.season, detail.episodes);

    const next = nextEpisodePlace(t, progress);
    const wanted = snap?.season ?? next?.s ?? detail.season;
    let at = Math.max(0, seasons.findIndex((s) => s.n === wanted));
    const pills = seasons.map((s) => button(tr('season', { n: s.n }), null, { class: 'btn-text', tabindex: '-1' }));
    const pillTrack = el('div', { class: 'track pills' }, pills);
    const track = el('div', { class: 'track' });
    const section = el('section', { class: 'row row-episodes' }, pillTrack, track);
    this.rows.append(section);

    const canPlay = source.can('play');
    const zone = { id: 'episodes', els: [], imgs: [], hasLoaded: false, track, anchor: section };
    const fillEpisodes = (seasonNum, list) => {
      this.season = seasonNum;
      pills.forEach((p, i) => p.classList.toggle('is-current', i === at));
      if (!list) {
        zone.els = [];
        zone.imgs = [];
        zone.hasLoaded = false;
        zone.view = () => page;
        track.replaceChildren(...Array.from({ length: Math.min(5, seasons[at].count || 5) }, emptyCard));
        return;
      }
      zone.els = list.map((e, idx) => {
        const img = watchLoad(el('img', { class: 'art', alt: '', decoding: 'async', draggable: 'false' }));
        if (e.still) img.dataset.src = e.still;
        const here = progress?.s === seasonNum && progress.e === e.n;
        const isNext = Boolean(next && next.s === seasonNum && next.e === e.n);
        const pct = here ? progress.at : (e.at > 0 ? e.at : 0);
        const watched = isEpisodeWatched(t.id, seasonNum, e.n);
        return attachContext(el('button', { type: 'button', class: 'card', 'aria-current': isNext ? 'true' : null, 'data-watched': watched ? '1' : null, tabindex: '-1', onclick: () => { if (canPlay) this.play(t, seasonNum, e.n, { row: 'title', at: idx }); } },
          el('span', { class: 'face' }, img, episodeCheck(watched), !watched && pct > 0 && bar(pct)),
          el('span', { class: 'caption' }, `${e.n}. ${e.name}`)), { kind: 'episode', title: t, season: seasonNum, episode: e, at: idx });
      });
      zone.imgs = imgsOf(zone.els);
      zone.hasLoaded = false;
      track.replaceChildren(...zone.els);
      zone.view = (i) => ({
        key: `episode:${t.id}:${seasonNum}:${list[i].n}`,
        title: t,
        still: true,
        info: () => episodeLead(t, seasonNum, list[i], LOGO),
        more: () => episodeDetails(list[i]),
      });
    };

    const loadSeason = (seasonNum) => {
      clearTimeout(this.seasonTimer);
      const gen = this.gen;
      this.seasonTimer = setTimeout(async () => {
        const res = await source.titleDetail(store.profileId, t.id, seasonNum);
        if (gen !== this.gen || !res.ok || !track.isConnected) return;
        seasonCache.set(seasonNum, res.data.episodes);
        if (this.season !== seasonNum) return;
        fillEpisodes(seasonNum, res.data.episodes);
        this.wire(zone);
        const targetIdx = next && next.s === seasonNum ? res.data.episodes.findIndex((e) => e.n === next.e) : -1;
        const col = targetIdx >= 0 ? targetIdx : 0;
        this.grid.resize('episodes', zone.els.length, col);
        this.slide(zone, col);
        if (this.wantEpisodes && zone.els.length) {
          const epRow = this.zones.findIndex((z) => z.id === 'episodes');
          if (epRow >= 0) {
            this.wantEpisodes = false;
            this.grid.goto(epRow, col);
            this.paintRows({ now: true });
            return;
          }
        }
        this.load();
      }, SEASON_DEBOUNCE_MS);
    };

    const initialList = seasonCache.get(seasons[at].n) ?? null;
    fillEpisodes(seasons[at].n, initialList);
    if (!initialList && !source.isDemo) loadSeason(seasons[at].n);
    const targetIdx = next && next.s === this.season && initialList ? initialList.findIndex((e) => e.n === next.e) : -1;
    zone.start = targetIdx >= 0 ? targetIdx : 0;
    this.add({
      id: 'seasons', els: pills, start: at, track: pillTrack, anchor: section, view: () => page,
      onFocus: (i) => {
        if (i === at) return;
        at = i;
        const seasonNum = seasons[at].n;
        const list = seasonCache.get(seasonNum) ?? null;
        fillEpisodes(seasonNum, list);
        if (list) {
          this.wire(zone);
          this.grid.resize('episodes', zone.els.length, 0);
          this.slide(zone, 0);
          this.load();
        } else {
          this.grid.resize('episodes', 0, 0);
          loadSeason(seasonNum);
        }
      },
    });
    this.add(zone);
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
    const { node, lines } = about(this.app);
    this.el.append(node);
    this.zones = lines.map((els, i) => ({ id: `about-${i}`, els, length: els.length }));
    this.grid = new FocusGrid(this.zones);
    this.focus = new ScreenFocus(this.grid, { direct: true });
    this.zones.forEach((z) => this.wire(z));
    this.paintRows();
  }

  historyScreen(route, snap) {
    const scroller = el('div', { class: 'history-scroller' });
    this.rows = scroller;
    this.el.append(el('div', { class: 'history-window' }, scroller), this.rail());
    const rebuild = (zones) => {
      // reset() leaves the last page's focus behind, so only a list that is already on this page counts.
      const here = this.grid ? this.focus : null;
      const prevId = this.grid?.zone?.id;
      const prevCol = this.grid?.zone ? (this.grid.col ?? 0) : 0;
      const wasEmpty = Boolean(here) && !this.zones.length && here.at === here.current;
      const wasOpen = wasEmpty ? false : (here?.open ?? false);
      const railAt = here?.at ?? null;
      this.zones = zones;
      this.grid = new FocusGrid(this.zones);
      this.focus = new ScreenFocus(this.grid, this.railFor());
      this.zones.forEach((z) => this.wire(z));
      if (prevId) {
        const at = this.zones.findIndex((z) => z.id === prevId);
        if (at >= 0) this.grid.goto(at, prevCol);
      } else if (snap?.focus) {
        this.grid.restore(snap.focus);
      }
      this.focus.open = wasOpen || !zones.length;
      if (railAt !== null) this.focus.at = railAt;
      this.paintRows({ now: true });
    };
    this.historyCtrl = createHistoryPage(this, { onZonesChanged: rebuild });
    scroller.append(this.historyCtrl.node);
    if (!this.grid) rebuild([]);
  }

  whyScreen(route) {
    this.whyCtrl = buildWhyPage(this.app, route);
    const wrap = el('div', { class: 'why-wrap' }, this.whyCtrl.node);
    this.simple(wrap, this.whyCtrl.buttons);
  }

  liveScreen(route, snap) {
    this.liveView?.destroy();
    this.liveView = new TvLiveView(this, route, snap);
  }

  tickLiveClock() {
    this.liveView?.tick();
  }

  // Search ------------------------------------------------------------------

  searchScreen(route, snap) {
    this.search = new TvSearch(this, snap);
  }

  // Back takes off one layer at a time. Returns true when there was one inside this screen.
  peel() {
    if (backAsk(this)) return true;
    if (closeLoading(this)) { this.focusEl?.focus({ preventScroll: true }); return true; }
    if (this.player) return this.player.peel();
    if (this.search) return this.search.peel();
    if (this.liveView?.peel?.()) return true;
    return false;
  }

  // Keys --------------------------------------------------------------------

  // A real keyboard types straight into the TV search. Returns true when the key was used.
  type(key) {
    if (this.code) {
      if (key === 'Backspace') this.code.erase(); else this.code.type(key.toUpperCase());
      return true;
    }
    if (this.search) return this.search.type(key);
    if (this.player) return this.player.type?.(key) ?? false;
    if (this.liveView && this.route?.name === 'live') return this.liveView.type?.(key) ?? false;
    return false;
  }

  repaint() {
    if (this.search) this.search.paint();
    else if (this.liveView) this.liveView.paint();
    else this.paintRows();
  }

  // Holding OK half a second on any card, episode, channel or history line opens our own menu.
  get canHold() {
    if (this.loading || this.player || this.ask || this.focus?.open) return false;
    if (this.liveView?.isTyping) return false;
    return hasContext(this.focusEl);
  }

  get activeField() {
    if (this.loading || this.player || this.ask) return null;
    if (this.search?.field?.isOpen) return this.search.field;
    if (this.code?.field?.isOpen) return this.code.field;
    return null;
  }

  hold() {
    openContext(this, this.focusEl);
  }

  key(name) {
    if (this.ask) { askKey(this, name); return; }
    if (this.code && name === 'back') {
      if (this.grid?.row > 0) { this.grid.goto(0, 0); this.paintRows(); }
      else if (store.code) this.code.erase();
      else this.app.back();
      return;
    }
    if (this.loading) { if (name === 'back') this.app.back(); else this.loading.key(name); return; }
    if (this.player) { this.player.key(name); return; }
    if (this.wantEpisodes) this.wantEpisodes = false;
    if (this.search && this.search.beforeKey(name)) return;
    if (this.liveView && this.liveView.beforeKey(name)) return;
    if (name === 'enter') { tap(this.focusEl); this.focusEl?.click(); }
    else if (name === 'back') {
      if (!this.focus || this.focus.back() === 'leave') this.app.back(); else this.repaint();
    } else {
      if (name === 'down' && this.homeRows && !this.focus?.open) this.ensureHomeRows(this.currentHomeRowIndex() + 1);
      if (this.focus?.move(name)) this.repaint();
    }
  }

  destroy() {
    this.reset();
    this.el.remove();
  }
}
