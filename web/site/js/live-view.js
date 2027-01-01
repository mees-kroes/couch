// Live TV browse page across TV (4-column virtualized wall), Desktop (auto-column virtualized grid),
// and Phone (96px virtualized rows). Two rows of chips (lists, kinds) sit above one line of channels.
import { attachContext, openContext, withDots } from './context.js';
import { bar, el, icon } from './dom.js';
import { LiveFocus, ScreenFocus } from './focus.js';
import { spoken, tr } from './language.js';
import { liveNow } from './clock.js';
import { nowNext } from './library.js';
import { ALL, MINE, forgetPicturesGone, kindLabel, lastList, lineOf, listName, rememberList, takeOn } from './live-data.js';
import { BigNumber } from './live-number.js';
import { LivePics, livePic, showLive } from './live-pic.js';
import { source } from './source.js';
import { store } from './store.js';

export const CHIP_MS = 250;
export const LIVE_CLOCK_MS = 30000;
export const LIVE_MIN_REFRESH_MS = 60000;
export const LIVE_PERIODIC_MS = 300000;

const NOT_READY_MS = 10000;
const RETRY_MS = [3000, 6000, 12000, 30000];
const FAST_MS = 200;
const SETTLE_MS = 150;

const TV_COLS = 4;
const TV_TILE_H = 312;
const TV_ROW_GAP = 34;
const TV_ROW_STRIDE = TV_TILE_H + TV_ROW_GAP;
const TV_CHIPS_1_H = 94;
const TV_CHIPS_2_H = 166;
const TV_VISIBLE_W = 1680;
const TV_SCREEN_ROWS = 3;
const TV_BUF_ABOVE = 1;
const TV_BUF_BELOW = 1;

const DESK_TILE_MIN = 268;
const DESK_GAP_X = 18;
const DESK_GAP_Y = 24;
const DESK_META_H = 54;
const DESK_BUF_ROWS = 2;

const PHONE_ROW_H = 96;
const PHONE_BUF_ROWS = 2;

const WAITING_TILES = 8;

const clampProgress = (done) => Math.max(0.02, Math.min(1, done));
const pad2 = (n) => String(n).padStart(2, '0');
const clockHm = (d) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;

// Start time and league/round for an event channel ("20:20 · Lantern Cup", or with short weekday when not today).
export function eventLine(c, now = new Date()) {
  const parts = [];
  if (Number.isFinite(c?.startsAt)) {
    const d = new Date(c.startsAt);
    const clock = clockHm(d);
    const sameDay = d.getFullYear() === now.getFullYear()
      && d.getMonth() === now.getMonth()
      && d.getDate() === now.getDate();
    if (sameDay) {
      parts.push(clock);
    } else {
      let day = '';
      try {
        if (typeof Intl !== 'undefined' && Intl.DateTimeFormat) {
          day = new Intl.DateTimeFormat(spoken(), { weekday: 'short' }).format(d);
        }
      } catch { /* fallback without weekday */ }
      parts.push(day ? `${day} ${clock}` : clock);
    }
  }
  if (c?.about) parts.push(c.about);
  return parts.join(' · ');
}

function channelLineInfo(c, now = new Date()) {
  if (!c) return { sub: '', done: null, hasGuide: false };
  if (c.kind === 'events') {
    const sub = eventLine(c, now);
    return { sub, done: null, hasGuide: Boolean(sub) };
  }
  const p = nowNext(c, now);
  return p ? { sub: p.now, done: p.done, hasGuide: true } : { sub: '', done: null, hasGuide: false };
}

function blankPic(size = 's') {
  const pic = el('span', { class: 'live-pic' });
  pic.live = { id: null, url: null, size };
  return pic;
}

function clearPic(pic) {
  if (!pic?.live) return;
  pic.live.id = null;
  pic.live.url = null;
  pic.classList.remove('is-no-pic');
  pic.replaceChildren();
}

function setNodeBar(container, barEl, barFill, done) {
  if (done !== null && Number.isFinite(done)) {
    barFill.style.transform = `scaleX(${clampProgress(done)})`;
    if (barEl.parentNode !== container) container.append(barEl);
  } else if (barEl.parentNode) {
    barEl.remove();
  }
}

function tileAriaLabel(c, sub) {
  const head = c.number != null ? `${c.number} ${c.name}` : c.name;
  return sub ? `${head}, ${sub}` : head;
}

// Channel tile for TV, Desktop and Search. Accepts `null` for an empty placeholder slot.
export function liveTile(c, now = new Date(), { deferPic = false, keepReachable = false, ...props } = {}) {
  const pic = c && !deferPic ? livePic(c) : blankPic();
  const barEl = bar(0);
  const barFill = barEl.querySelector('i');
  const face = el('span', { class: 'face live-face' }, pic);
  const numEl = el('span', { class: 'live-num' });
  const nameEl = el('span', { class: 'live-name' });
  const titleEl = el('span', { class: 'live-title' }, nameEl);
  const subEl = el('span', { class: 'live-sub' });
  const metaEl = el('span', { class: 'live-meta' }, titleEl);
  const node = el('button', {
    type: 'button',
    class: 'card ch-card live-tile',
    ...props,
  }, face, metaEl);
  node._face = face;
  node._pic = pic;
  node._barEl = barEl;
  node._barFill = barFill;
  node._metaEl = metaEl;
  node._titleEl = titleEl;
  node._numEl = numEl;
  node._nameEl = nameEl;
  node._subEl = subEl;
  node._channel = null;
  node._index = null;
  node._keepReachable = Boolean(keepReachable);
  node._tabindex = props.tabindex ?? null;
  bindLiveTile(node, c, now, { deferPic, skipInitialPic: Boolean(c && !deferPic) });
  return node;
}

// Binds or reuses an existing live tile for channel `c` (or null for an empty slot).
function bindLiveTile(node, c, now = new Date(), { deferPic = false, skipInitialPic = false } = {}) {
  node._channel = c ?? null;
  if (!c) {
    node.classList.add('is-empty-slot');
    node.classList.remove('is-no-guide');
    delete node.dataset.channel;
    node.removeAttribute('data-channel');
    node.removeAttribute('aria-label');
    node.setAttribute('aria-hidden', 'true');
    node.setAttribute('tabindex', '-1');
    if (node._keepReachable) node.removeAttribute('disabled');
    else node.setAttribute('disabled', '');
    clearPic(node._pic);
    setNodeBar(node._face, node._barEl, node._barFill, null);
    if (node._numEl.parentNode) node._numEl.remove();
    node._nameEl.textContent = '';
    if (node._subEl.parentNode) node._subEl.remove();
    return;
  }
  const { sub, done, hasGuide } = channelLineInfo(c, now);
  node.classList.remove('is-empty-slot');
  node.classList.toggle('is-no-guide', !hasGuide);
  node.removeAttribute('aria-hidden');
  node.removeAttribute('disabled');
  if (node._tabindex === null) node.removeAttribute('tabindex');
  else node.setAttribute('tabindex', node._tabindex);
  node.setAttribute('data-channel', c.id);
  node.setAttribute('aria-label', tileAriaLabel(c, sub));
  if (!skipInitialPic) {
    if (deferPic) {
      if (node._pic.live.id !== c.id) clearPic(node._pic);
    } else {
      showLive(node._pic, c);
    }
  }
  setNodeBar(node._face, node._barEl, node._barFill, done);
  if (c.number != null) {
    const numStr = String(c.number);
    if (node._numEl.textContent !== numStr) node._numEl.textContent = numStr;
    if (node._numEl.parentNode !== node._titleEl) node._titleEl.prepend(node._numEl);
  } else if (node._numEl.parentNode) {
    node._numEl.remove();
  }
  if (node._nameEl.textContent !== c.name) node._nameEl.textContent = c.name;
  if (sub) {
    if (node._subEl.textContent !== sub) node._subEl.textContent = sub;
    if (node._subEl.parentNode !== node._metaEl) node._metaEl.append(node._subEl);
  } else if (node._subEl.parentNode) {
    node._subEl.remove();
  }
}

// Updates a live tile in place as the clock moves or guide data arrives, never moving focus.
export function updateLiveTile(node, c, now = new Date()) {
  if (!node || !c) return;
  node._channel = c;
  const { sub, done, hasGuide } = channelLineInfo(c, now);
  node.classList.remove('is-empty-slot');
  node.classList.toggle('is-no-guide', !hasGuide);
  node.setAttribute('aria-label', tileAriaLabel(c, sub));
  setNodeBar(node._face, node._barEl, node._barFill, done);
  if (c.number != null) {
    const numStr = String(c.number);
    if (node._numEl.textContent !== numStr) node._numEl.textContent = numStr;
    if (node._numEl.parentNode !== node._titleEl) node._titleEl.prepend(node._numEl);
  } else if (node._numEl.parentNode) {
    node._numEl.remove();
  }
  if (node._nameEl.textContent !== c.name) node._nameEl.textContent = c.name;
  if (sub) {
    if (node._subEl.textContent !== sub) node._subEl.textContent = sub;
    if (node._subEl.parentNode !== node._metaEl) node._metaEl.append(node._subEl);
  } else if (node._subEl.parentNode) {
    node._subEl.remove();
  }
  // Without live stills, a programme rollover may bring a new guide picture.
  if (!source.can('lists') && node._pic?.live?.id === c.id) showLive(node._pic, c);
}

// Phone list row: 128x72 live picture, number + name, what is on, thin time line, dots button.
export function livePhoneRow(c, now = new Date(), { deferPic = false, onPlay, onMenu } = {}) {
  const pic = c && !deferPic ? livePic(c) : blankPic();
  const picWrap = el('span', { class: 'channel-pic' }, pic);
  const numEl = el('span', { class: 'live-num' });
  const nameEl = el('span', { class: 'channel-name' });
  const headEl = el('span', { class: 'channel-head' }, nameEl);
  const nowEl = el('span', { class: 'channel-now' });
  const barEl = bar(0);
  const barFill = barEl.querySelector('i');
  const infoEl = el('span', { class: 'channel-info' }, headEl);
  const main = el('button', {
    type: 'button',
    class: 'channel-row',
    onclick: () => { if (main._channel) onPlay?.(main._channel); },
  }, picWrap, infoEl);
  main._pic = pic;
  main._headEl = headEl;
  main._numEl = numEl;
  main._nameEl = nameEl;
  main._nowEl = nowEl;
  main._barEl = barEl;
  main._barFill = barFill;
  main._infoEl = infoEl;
  main._channel = null;

  if (!onMenu) {
    bindLivePhoneRow(main, c, now, { deferPic, skipInitialPic: Boolean(c && !deferPic) });
    return main;
  }
  const menu = el('button', {
    type: 'button',
    class: 'round channel-menu',
    'aria-haspopup': 'menu',
    onclick: (event) => { if (main._channel) onMenu(main._channel, event.currentTarget, main); },
  }, icon('dots'));
  const item = el('div', { class: 'channel-item' }, main, menu);
  item._main = main;
  item._menu = menu;
  bindLivePhoneRow(item, c, now, { deferPic, skipInitialPic: Boolean(c && !deferPic) });
  return item;
}

function bindLivePhoneRow(node, c, now = new Date(), { deferPic = false, skipInitialPic = false } = {}) {
  const main = node?._main ?? (node?.classList?.contains('channel-row') ? node : node?.querySelector?.('.channel-row'));
  const menu = node?._menu ?? null;
  if (!main) return;
  main._channel = c ?? null;
  if (!c) {
    node.classList.add('is-empty-slot');
    main.classList.add('is-empty-slot');
    main.classList.remove('is-no-guide');
    delete main.dataset.channel;
    main.removeAttribute('data-channel');
    main.removeAttribute('aria-label');
    main.setAttribute('aria-hidden', 'true');
    main.setAttribute('tabindex', '-1');
    main.setAttribute('disabled', '');
    clearPic(main._pic);
    if (main._numEl.parentNode) main._numEl.remove();
    main._nameEl.textContent = '';
    if (main._nowEl.parentNode) main._nowEl.remove();
    if (main._barEl.parentNode) main._barEl.remove();
    if (menu) menu.hidden = true;
    return;
  }
  const { sub, done, hasGuide } = channelLineInfo(c, now);
  node.classList.remove('is-empty-slot');
  main.classList.remove('is-empty-slot');
  main.classList.toggle('is-no-guide', !hasGuide);
  main.removeAttribute('aria-hidden');
  main.removeAttribute('tabindex');
  main.removeAttribute('disabled');
  main.setAttribute('data-channel', c.id);
  main.setAttribute('aria-label', tileAriaLabel(c, sub));
  if (!skipInitialPic) {
    if (deferPic) {
      if (main._pic.live.id !== c.id) clearPic(main._pic);
    } else {
      showLive(main._pic, c);
    }
  }
  if (c.number != null) {
    const numStr = String(c.number);
    if (main._numEl.textContent !== numStr) main._numEl.textContent = numStr;
    if (main._numEl.parentNode !== main._headEl) main._headEl.prepend(main._numEl);
  } else if (main._numEl.parentNode) {
    main._numEl.remove();
  }
  if (main._nameEl.textContent !== c.name) main._nameEl.textContent = c.name;
  if (sub) {
    if (main._nowEl.textContent !== sub) main._nowEl.textContent = sub;
    if (main._nowEl.parentNode !== main._infoEl) {
      if (main._barEl.parentNode === main._infoEl) main._barEl.before(main._nowEl);
      else main._infoEl.append(main._nowEl);
    }
  } else if (main._nowEl.parentNode) {
    main._nowEl.remove();
  }
  setNodeBar(main._infoEl, main._barEl, main._barFill, done);
  if (menu) {
    menu.hidden = false;
    menu.setAttribute('aria-label', tr('watching.menu', { title: c.name }));
  }
}

export function updateLivePhoneRow(node, c, now = new Date()) {
  const main = node?._main ?? (node?.classList?.contains('channel-row') ? node : node?.querySelector?.('.channel-row'));
  if (!main || !c) return;
  main._channel = c;
  const { sub, done, hasGuide } = channelLineInfo(c, now);
  main.classList.toggle('is-no-guide', !hasGuide);
  main.setAttribute('aria-label', tileAriaLabel(c, sub));
  if (c.number != null) {
    const numStr = String(c.number);
    if (main._numEl.textContent !== numStr) main._numEl.textContent = numStr;
    if (main._numEl.parentNode !== main._headEl) main._headEl.prepend(main._numEl);
  } else if (main._numEl.parentNode) {
    main._numEl.remove();
  }
  if (main._nameEl.textContent !== c.name) main._nameEl.textContent = c.name;
  if (sub) {
    if (main._nowEl.textContent !== sub) main._nowEl.textContent = sub;
    if (main._nowEl.parentNode !== main._infoEl) {
      if (main._barEl.parentNode === main._infoEl) main._barEl.before(main._nowEl);
      else main._infoEl.append(main._nowEl);
    }
  } else if (main._nowEl.parentNode) {
    main._nowEl.remove();
  }
  setNodeBar(main._infoEl, main._barEl, main._barFill, done);
  if (!source.can('lists') && main._pic?.live?.id === c.id) showLive(main._pic, c);
}

// Keeps store.me.savedChannels aligned with card flags returned by /api/live?list=...
function syncSavedFromLine(line) {
  if (source.isDemo || !source.can('lists') || !line || line.profileId !== store.profileId) return;
  for (const c of line.cards.values()) {
    if (Boolean(c.isSaved) !== store.isChannelSaved(c.id)) store.toggleChannelSaved(c.id);
  }
}

function makeTimeout(fn, ms) {
  const clear = globalThis.clearTimeout;
  const id = globalThis.setTimeout(fn, ms);
  return () => { try { clear(id); } catch { /* ignore */ } };
}

function makeInterval(fn, ms) {
  const clear = globalThis.clearInterval;
  const id = globalThis.setInterval(fn, ms);
  return () => { try { clear(id); } catch { /* ignore */ } };
}

// Drives 30s clock updates, immediate now -> next rollover, 60s-throttled refresh on end, and 5-minute refresh.
export class LiveGuideTracker {
  constructor({ onTick, onRefresh, isDemo = false } = {}) {
    this.onTick = onTick;
    this.onRefresh = onRefresh;
    this.isDemo = Boolean(isDemo);
    this.channels = [];
    this.lastFetchAt = Date.now();
    this.endedSeen = new Map();
    this.clockTimer = null;
    this.endTimer = null;
    this.throttleTimer = null;
    this.periodicTimer = null;
    this.stopped = false;
    this.refreshDue = false;
    this.onVisibility = () => {
      if (this.stopped || this.isHidden()) return;
      this.onTick?.(new Date());
      if (this.markEnded(liveNow())) this.refreshDue = true;
      this.scheduleNextEnd();
      if (this.refreshDue) {
        this.refreshDue = false;
        this.requestRefresh();
      }
    };
    if (typeof document !== 'undefined' && document.addEventListener) {
      document.addEventListener('visibilitychange', this.onVisibility);
    }
  }

  isHidden() {
    return typeof document !== 'undefined' && document.visibilityState === 'hidden';
  }

  markEnded(nowMs) {
    let anyEnded = false;
    for (const c of this.channels) {
      const endAt = c?.now?.endAt;
      if (Number.isFinite(endAt) && endAt <= nowMs && this.endedSeen.get(c.id) !== endAt) {
        this.endedSeen.set(c.id, endAt);
        anyEnded = true;
      }
    }
    return anyEnded;
  }

  fireRefresh() {
    this.refreshDue = false;
    this.throttleTimer?.();
    this.throttleTimer = null;
    this.lastFetchAt = Date.now();
    this.onRefresh?.();
  }

  setChannels(channels, { fetched = false } = {}) {
    this.channels = Array.isArray(channels) ? channels : [];
    if (fetched) {
      this.lastFetchAt = Date.now();
      this.endedSeen.clear();
      this.refreshDue = false;
    }
    this.scheduleNextEnd();
    if (!this.stopped && !this.clockTimer) {
      this.clockTimer = makeInterval(() => this.tick(), LIVE_CLOCK_MS);
    }
    if (fetched || !this.periodicTimer) this.schedulePeriodic();
  }

  noteFetch() {
    this.lastFetchAt = Date.now();
    this.endedSeen.clear();
    this.refreshDue = false;
    this.schedulePeriodic();
  }

  schedulePeriodic() {
    this.periodicTimer?.();
    this.periodicTimer = null;
    if (this.stopped || this.isDemo) return;
    this.periodicTimer = makeTimeout(() => {
      this.periodicTimer = null;
      if (this.stopped) return;
      if (this.isHidden()) {
        this.refreshDue = true;
        return;
      }
      this.fireRefresh();
    }, LIVE_PERIODIC_MS);
  }

  scheduleNextEnd() {
    this.endTimer?.();
    this.endTimer = null;
    if (this.stopped || !this.channels.length) return;
    const nowMs = liveNow();
    let earliest = Infinity;
    for (const c of this.channels) {
      const endAt = c?.now?.endAt;
      if (!Number.isFinite(endAt) || endAt <= nowMs) continue;
      if (this.endedSeen.get(c.id) === endAt) continue;
      if (endAt < earliest) earliest = endAt;
    }
    if (!Number.isFinite(earliest)) return;
    const delay = Math.max(50, Math.min(earliest - nowMs + 50, 3600000));
    this.endTimer = makeTimeout(() => {
      this.endTimer = null;
      this.tick();
    }, delay);
  }

  tick() {
    if (this.stopped) return;
    const nowMs = liveNow();
    if (this.isHidden()) {
      if (this.markEnded(nowMs)) this.refreshDue = true;
      this.scheduleNextEnd();
      return;
    }
    this.onTick?.(new Date());
    if (this.markEnded(nowMs)) this.requestRefresh();
    this.scheduleNextEnd();
  }

  requestRefresh() {
    if (this.stopped || this.isDemo) return;
    if (this.isHidden()) {
      this.refreshDue = true;
      return;
    }
    const elapsed = Date.now() - this.lastFetchAt;
    if (elapsed >= LIVE_MIN_REFRESH_MS) {
      this.fireRefresh();
      return;
    }
    if (this.throttleTimer) return;
    const waitMs = Math.max(10, LIVE_MIN_REFRESH_MS - elapsed);
    this.throttleTimer = makeTimeout(() => {
      this.throttleTimer = null;
      if (this.stopped) return;
      if (this.isHidden()) {
        this.refreshDue = true;
        return;
      }
      this.fireRefresh();
    }, waitMs);
  }

  stop() {
    this.stopped = true;
    this.clockTimer?.();
    this.endTimer?.();
    this.throttleTimer?.();
    this.periodicTimer?.();
    this.clockTimer = this.endTimer = this.throttleTimer = this.periodicTimer = null;
    if (typeof document !== 'undefined' && document.removeEventListener && this.onVisibility) {
      document.removeEventListener('visibilitychange', this.onVisibility);
    }
  }
}

// Shared line opening, renewal, retry and picture sleep control for all three views.
class LivePageBase {
  constructor(view, route) {
    this.view = view;
    this.route = route;
    this.profileId = store.profileId;
    this.line = null;
    this.unsub = null;
    this.openGen = 0;
    this.isOpening = false;
    this.hasOpened = false;
    this.destroyed = false;
    this.retryTimer = null;
    this.retryStep = 0;
    this.retryArgs = null;
    this.retryDue = false;
    this.isBehind = false; // the last question about what is shown got no answer
    this.locatingAnchor = null;
    this.locatedFor = null;
    this.settleTimer = null;
    this.pics = new LivePics();
    this.tracker = new LiveGuideTracker({
      isDemo: source.isDemo,
      onTick: (now) => this.tick(now),
      onRefresh: () => this.refresh(),
    });
    this.unsubStatus = typeof source.onStatus === 'function'
      ? source.onStatus((away) => {
        if (!away) this.onReachable();
      })
      : null;
    this.onOnline = () => this.onReachable();
    this.onVisibility = () => {
      if (this.destroyed || document.visibilityState === 'hidden') return;
      if (this.retryDue) this.catchUp();
    };
    if (typeof globalThis.addEventListener === 'function') globalThis.addEventListener('online', this.onOnline);
    if (typeof document !== 'undefined' && document.addEventListener) document.addEventListener('visibilitychange', this.onVisibility);
    this.syncAsleep();
  }

  syncAsleep() {
    const v = this.view;
    this.pics.isAsleep = Boolean(v.ask || v.loading || v.player || v.search || v.railOpen);
  }

  clearRetry() {
    clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.retryArgs = null;
    this.retryDue = false;
  }

  clearLocate() {
    this.locatingAnchor = null;
    this.locatedFor = null;
  }

  locateChannel(line, id, idx) {
    this.locatedFor = { line, version: line.version, id };
    const anchor = { line, id, idx };
    this.locatingAnchor = anchor;
    line.locate(id).then((res) => {
      if (this.destroyed || this.line !== line) return;
      if (!res.ok && this.locatedFor?.line === line && this.locatedFor?.id === id) this.locatedFor = null;
      if (this.locatingAnchor === anchor) this.locatingAnchor = null;
    });
  }

  onReachable() {
    if (this.destroyed || this.isOpening || (!this.retryArgs && !this.isBehind)) return;
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
      this.retryDue = true;
      return;
    }
    this.catchUp();
  }

  // Couch is there again: the list that never came, or what is on now with its pictures.
  catchUp() {
    if (this.retryArgs) {
      this.runRetry();
      return;
    }
    this.retryDue = false;
    if (!this.isBehind) return;
    forgetPicturesGone();
    this.pics.renew();
    this.refresh();
  }

  scheduleRetry(ms, line, openArg, gen, opts) {
    this.clearRetry();
    this.retryArgs = { line, openArg, gen, opts };
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      if (this.destroyed || gen !== this.openGen || this.line !== line) {
        this.retryArgs = null;
        return;
      }
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
        this.retryDue = true;
        return;
      }
      this.runRetry();
    }, ms);
  }

  runRetry() {
    if (this.destroyed || this.isOpening || !this.retryArgs) return;
    const { line, openArg, gen, opts } = this.retryArgs;
    this.clearRetry();
    if (gen !== this.openGen || this.line !== line) return;
    this.openLine(line, openArg, gen, opts);
  }

  start(snap) {
    const came = takeOn();
    let list;
    let kind;
    let opts;
    if (came) {
      list = came.list || lastList();
      kind = came.kind || ALL;
      opts = {
        fromPlayer: true,
        index: Number.isInteger(came.index) && came.index >= 0 ? came.index : null,
        id: came.id ?? null,
        snap,
      };
    } else if (snap?.live?.list) {
      list = snap.live.list;
      kind = snap.live.kind || ALL;
      opts = { fromPlayer: false, snap };
    } else if (this.route?.list) {
      list = this.route.list;
      kind = this.route.kind || ALL;
      opts = { fromPlayer: false, snap: null };
    } else {
      list = lastList();
      kind = ALL;
      opts = { fromPlayer: false, snap: null };
    }
    this.loadLine(list, kind, opts, { isPageOpen: true });
  }

  loadLine(list, kind, opts = {}, { isPageOpen = false } = {}) {
    const gen = ++this.openGen;
    this.isOpening = false;
    this.retryStep = 0;
    this.clearRetry();
    this.clearLocate();
    clearTimeout(this.settleTimer);
    this.settleTimer = null;
    this.unsub?.();
    this.unsub = null;
    this.hasOpened = false;
    this.isBehind = false;

    const line = lineOf(list, kind, this.profileId);
    this.line = line;
    this.unsub = line.on(() => {
      if (!this.destroyed && !this.isOpening) this.onLineUpdate();
    });

    if (line.total === null) line.takeKept();

    if (opts.fromPlayer) {
      if (line.total !== null) {
        if (opts.index !== null && opts.index < line.total) {
          const at = line.at(opts.index);
          if (!opts.id || !at || at.id === opts.id) {
            this.hasOpened = true;
            this.applyLoaded({ targetIndex: opts.index, fromPlayer: true, snap: opts.snap, fetched: false });
            this.renewVisible(); // what is on moved on while somebody was watching, and "mine" can be new
            return;
          }
        } else if (opts.id) {
          const idx = line.indexOf(opts.id);
          if (idx >= 0) {
            this.hasOpened = true;
            this.applyLoaded({ targetIndex: idx, fromPlayer: true, snap: opts.snap, fetched: false });
            this.renewVisible();
            return;
          }
        }
      }
      if (line.total === null) this.renderWaiting();
      const openArg = opts.index !== null
        ? { from: Math.max(0, opts.index - 12) }
        : (opts.id ? { at: opts.id } : { from: 0 });
      this.openLine(line, openArg, gen, opts);
      return;
    }

    const from = this.initialFrom(opts.snap);
    if (line.total !== null) {
      this.hasOpened = true;
      this.applyLoaded({ snap: opts.snap, resetScroll: Boolean(opts.resetScroll), fetched: false });
      if (!isPageOpen) return;
    } else {
      this.renderWaiting();
    }
    this.openLine(line, { from }, gen, opts);
  }

  async openLine(line, openArg, gen, opts) {
    if (this.destroyed || gen !== this.openGen || this.line !== line || this.isOpening) return;
    this.clearRetry();
    this.isOpening = true;
    let res;
    try {
      res = await line.open(openArg);
    } finally {
      if (gen === this.openGen) this.isOpening = false;
    }
    if (this.destroyed || gen !== this.openGen || this.line !== line) return;
    if (res.notReady) {
      this.scheduleRetry(NOT_READY_MS, line, openArg, gen, opts);
      return;
    }
    if (!res.ok) {
      if (line.total === null) {
        const ms = RETRY_MS[Math.min(this.retryStep, RETRY_MS.length - 1)];
        this.retryStep += 1;
        this.scheduleRetry(ms, line, openArg, gen, opts);
      } else {
        this.isBehind = true;
        this.tracker.schedulePeriodic();
      }
      return;
    }
    this.retryStep = 0;
    this.isBehind = false;
    syncSavedFromLine(line);
    let targetIndex = null;
    if (opts.fromPlayer && opts.id) {
      if (openArg.from !== undefined && opts.index !== null) {
        const at = line.at(opts.index);
        if (at && at.id === opts.id) {
          targetIndex = opts.index;
        } else {
          const idx = line.indexOf(opts.id);
          if (idx >= 0) targetIndex = idx;
          else return this.openLine(line, { at: opts.id }, gen, { ...opts, index: null });
        }
      } else {
        targetIndex = res.index >= 0 ? res.index : 0;
      }
    }
    const first = !this.hasOpened;
    this.hasOpened = true;
    this.applyLoaded({
      targetIndex,
      fromPlayer: Boolean(opts.fromPlayer),
      snap: first ? opts.snap : null,
      resetScroll: first && Boolean(opts.resetScroll),
      fetched: true,
      fromOpen: true,
      isUpdate: !first,
    });
  }

  async renewVisible() {
    if (this.destroyed || !this.line || this.line.total === null || this.line.total === 0) return;
    const [from, to] = this.visibleRange();
    if (to <= from) return;
    const line = this.line;
    const ok = await line.renew(from, to);
    if (this.destroyed || this.line !== line) return;
    this.isBehind = !ok;
    if (ok) {
      syncSavedFromLine(line);
      this.tracker.noteFetch();
    } else {
      this.tracker.schedulePeriodic();
    }
  }

  refresh() {
    if (this.destroyed || !this.line || this.isOpening) return;
    if (this.line.total === null) {
      if (this.retryArgs) this.runRetry();
      else this.openLine(this.line, { from: 0 }, this.openGen, { fromPlayer: false });
      return;
    }
    this.renewVisible();
  }

  visibleChannels() {
    if (!this.line || this.line.total === null) return [];
    const [from, to] = this.visibleRange();
    const list = [];
    for (let i = from; i < to; i++) {
      const c = this.line.at(i);
      if (c) list.push(c);
    }
    return list;
  }

  playChannel(c) {
    if (!c || !this.line) return;
    this.view.app.go({ name: 'play', channel: c.id, line: { list: this.line.list, kind: this.line.kind } });
  }

  initialFrom() { return 0; }
  visibleRange() { return [0, 0]; }
  renderWaiting() {}
  applyLoaded() {}
  onLineUpdate() {}
  tick() {}

  destroy() {
    this.destroyed = true;
    this.openGen += 1;
    this.isOpening = false;
    this.clearRetry();
    this.clearLocate();
    clearTimeout(this.settleTimer);
    this.settleTimer = null;
    this.unsub?.();
    this.unsub = null;
    this.unsubStatus?.();
    this.unsubStatus = null;
    if (typeof globalThis.removeEventListener === 'function' && this.onOnline) {
      globalThis.removeEventListener('online', this.onOnline);
    }
    if (typeof document !== 'undefined' && document.removeEventListener && this.onVisibility) {
      document.removeEventListener('visibilitychange', this.onVisibility);
    }
    this.pics.stop();
    this.tracker.stop();
  }
}

const listsSig = (lists) => (lists ?? []).map((l) => l.list).join(',');
const kindsSig = (kinds) => (kinds ?? []).map((k) => k.kind).join(',');

// ---------------------------------------------------------------------------
// TV Live TV: two sliding chip rows, 4-column virtualized wall, BigNumber.
// ---------------------------------------------------------------------------

export class TvLiveView extends LivePageBase {
  constructor(view, route, snap) {
    super(view, route);
    this.listItems = [];
    this.kindItems = [];
    this.listEls = [];
    this.kindEls = [];
    this.listsKey = '';
    this.kindsKey = '';
    this.mountedRows = new Map(); // rowIdx -> { rowEl, tiles: Map<col, node> }
    this.rowPool = [];
    this.tilePool = [];
    this.waitingMode = false;
    this.chipTimer = null;
    this.pendingChip = null;
    this.pendingMove = null;
    this.lastMoveAt = 0;
    this.lastWallRow = 0;
    this.moveDir = 1;
    this.lastVisKey = '';

    this.liveFocus = new LiveFocus({ cols: TV_COLS });
    this.number = new BigNumber({
      find: (n) => {
        if (!this.line) return Promise.resolve(null);
        const cur = this.focusedChannel();
        const country = cur?.country || (this.line.list !== MINE ? this.line.list : null);
        return this.line.byNumber(n, { country });
      },
      go: (found) => this.view.app.go({
        name: 'play',
        channel: found.channel.id,
        line: { list: found.line.list, kind: found.line.kind },
      }),
    });

    this.buildDom();
    this.start(snap);
  }

  get isTyping() { return this.number.isTyping; }

  buildDom() {
    const { view } = this;
    view.el.classList.add('is-live-browse', 'is-live-grid');
    this.listsTrack = el('div', { class: 'live-chip-track' });
    this.listsRow = el('div', { class: 'live-chip-row live-chip-lists', role: 'group', 'aria-label': tr('menu.live'), hidden: true }, this.listsTrack);
    this.kindsTrack = el('div', { class: 'live-chip-track' });
    this.kindsRow = el('div', { class: 'live-chip-row live-chip-kinds', role: 'group', hidden: true }, this.kindsTrack);
    this.chipsWrap = el('div', { class: 'live-chips-wrap', hidden: true }, this.listsRow, this.kindsRow);
    this.wallEl = el('div', { class: 'live-wall' });
    this.emptyInlineEl = el('p', { class: 'live-empty-msg', hidden: true }, tr('live.empty'));
    this.body = el('div', { class: 'live-body' }, this.chipsWrap, this.wallEl, this.emptyInlineEl);
    this.windowEl = el('div', { class: 'live-window' }, this.body);
    this.emptyFullEl = el('div', { class: 'empty', hidden: true }, el('h1', {}, tr('menu.live')), el('p', {}, tr('live.empty')));
    view.el.append(this.windowEl, this.emptyFullEl, view.rail(), this.number.el);
    view.focus = new ScreenFocus(this.liveFocus, view.railFor({ direct: false }));
  }

  initialFrom(snap) {
    const row = snap?.focus?.wallRow;
    return Number.isInteger(row) && row > 0 ? row * TV_COLS : 0;
  }

  hasKindsRow() {
    return this.kindItems.length > 1;
  }

  chipsHeight() {
    if (this.chipsWrap.hidden) return 0;
    return this.hasKindsRow() ? TV_CHIPS_2_H : TV_CHIPS_1_H;
  }

  focusedChannel() {
    if (!this.line || this.liveFocus.area !== 'wall') return null;
    const tile = this.mountedRows.get(this.liveFocus.wallRow)?.tiles.get(this.liveFocus.wallCol) ?? null;
    if (tile?._channel) return tile._channel;
    const idx = this.liveFocus.index;
    return idx >= 0 ? this.line.at(idx) : null;
  }

  clearPendingChip() {
    clearTimeout(this.chipTimer);
    this.chipTimer = null;
    this.pendingChip = null;
  }

  renderChips() {
    const line = this.line;
    if (!line || !line.lists.length) {
      this.chipsWrap.hidden = true;
      this.listsRow.hidden = true;
      this.kindsRow.hidden = true;
      this.listItems = [];
      this.kindItems = [];
      this.listEls = [];
      this.kindEls = [];
      this.listsKey = '';
      this.kindsKey = '';
      return;
    }
    this.chipsWrap.hidden = false;
    this.listsRow.hidden = false;

    const nextListsKey = listsSig(line.lists);
    if (nextListsKey !== this.listsKey) {
      this.listsKey = nextListsKey;
      // A chip that comes in front ("Your channels") does not push the remote onto another one.
      const held = this.listItems[this.liveFocus.listCol]?.list;
      const at = line.lists.findIndex((item) => item.list === held);
      if (at >= 0) this.liveFocus.listCol = at;
      this.listItems = line.lists;
      this.listEls = this.listItems.map((item, i) => el('button', {
        type: 'button',
        class: 'chip live-chip',
        tabindex: '-1',
        'data-list': item.list,
        onclick: () => {
          if (this.destroyed || this.view.ask || this.view.loading || this.view.player) return;
          this.view.focus.open = false;
          this.liveFocus.gotoLists(i);
          this.chooseList(item.list);
        },
      }, listName(item.list)));
      this.listsTrack.replaceChildren(...this.listEls);
    }

    const showKinds = line.kinds.length > 1;
    this.kindsRow.hidden = !showKinds;
    if (showKinds) {
      this.kindsRow.setAttribute('aria-label', listName(line.list));
      const nextKindsKey = kindsSig(line.kinds);
      if (nextKindsKey !== this.kindsKey) {
        this.kindsKey = nextKindsKey;
        const held = this.kindItems[this.liveFocus.kindCol]?.kind;
        const at = line.kinds.findIndex((item) => item.kind === held);
        if (at >= 0) this.liveFocus.kindCol = at;
        this.kindItems = line.kinds;
        this.kindEls = this.kindItems.map((item, i) => el('button', {
          type: 'button',
          class: 'chip live-chip',
          tabindex: '-1',
          'data-kind': item.kind,
          onclick: () => {
            if (this.destroyed || this.view.ask || this.view.loading || this.view.player) return;
            this.view.focus.open = false;
            this.liveFocus.gotoKinds(i);
            this.chooseKind(item.kind);
          },
        }, kindLabel(item.kind)));
        this.kindsTrack.replaceChildren(...this.kindEls);
      }
    } else {
      this.kindItems = [];
      this.kindEls = [];
      this.kindsKey = '';
      this.kindsTrack.replaceChildren();
    }

    const chosenList = Math.max(0, this.listItems.findIndex((l) => l.list === line.list));
    const chosenKind = showKinds ? Math.max(0, this.kindItems.findIndex((k) => k.kind === line.kind)) : 0;
    this.listEls.forEach((btn, i) => {
      const on = i === chosenList;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    });
    this.kindEls.forEach((btn, i) => {
      const on = i === chosenKind;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    });
    this.liveFocus.set({
      lists: this.listEls.length,
      kinds: showKinds ? this.kindEls.length : 0,
      total: Math.max(0, line.total ?? 0),
      chosenList,
      chosenKind,
    });
  }

  slideTrack(track, els, col) {
    const last = els[els.length - 1];
    if (!last || !els[col]) {
      track.style.transform = 'translate3d(0,0,0)';
      return;
    }
    const furthest = Math.max(0, last.offsetLeft + last.offsetWidth - TV_VISIBLE_W);
    track.style.transform = `translate3d(${-Math.min(els[col].offsetLeft, furthest)}px,0,0)`;
  }

  chooseList(list, { moveTo = null } = {}) {
    this.clearPendingChip();
    if (!list) return;
    rememberList(list, this.profileId);
    if (this.line && this.line.list === list && this.line.kind === ALL && this.line.total !== null) {
      if (moveTo === 'kinds') {
        if (this.hasKindsRow()) this.liveFocus.gotoKinds(this.liveFocus.chosenKind);
        else this.liveFocus.gotoWall(0);
      } else if (moveTo === 'wall') {
        this.liveFocus.gotoWall(0);
      }
      this.paint({ resetMove: true });
      return;
    }
    const chosenList = this.listItems.findIndex((l) => l.list === list);
    if (chosenList >= 0) {
      this.listEls.forEach((btn, i) => {
        const on = i === chosenList;
        btn.classList.toggle('is-current', on);
        btn.setAttribute('aria-pressed', String(on));
      });
      this.liveFocus.chosenList = chosenList;
    }
    if (list === MINE) this.kindsRow.hidden = true;
    this.pendingMove = moveTo;
    this.moveDir = 1;
    this.lastWallRow = 0;
    this.loadLine(list, ALL, { fromPlayer: false, resetScroll: true });
  }

  chooseKind(kind, { moveTo = null } = {}) {
    this.clearPendingChip();
    if (!kind || !this.line) return;
    const list = this.line.list;
    if (this.line.kind === kind && this.line.total !== null) {
      if (moveTo === 'wall') this.liveFocus.gotoWall(0);
      this.paint({ resetMove: true });
      return;
    }
    const chosenKind = this.kindItems.findIndex((k) => k.kind === kind);
    if (chosenKind >= 0) {
      this.kindEls.forEach((btn, i) => {
        const on = i === chosenKind;
        btn.classList.toggle('is-current', on);
        btn.setAttribute('aria-pressed', String(on));
      });
      this.liveFocus.chosenKind = chosenKind;
    }
    this.pendingMove = moveTo;
    this.moveDir = 1;
    this.lastWallRow = 0;
    this.loadLine(list, kind, { fromPlayer: false, resetScroll: true });
  }

  clearWall() {
    for (const rec of this.mountedRows.values()) {
      for (const tile of rec.tiles.values()) {
        this.pics.drop(tile._pic);
        clearPic(tile._pic);
        tile.remove();
        this.tilePool.push(tile);
      }
      rec.tiles.clear();
      rec.rowEl.remove();
      this.rowPool.push(rec.rowEl);
    }
    this.mountedRows.clear();
    this.pics.stand(null);
  }

  acquireTile() {
    if (this.tilePool.length) return this.tilePool.pop();
    const tile = liveTile(null, new Date(), {
      deferPic: true,
      keepReachable: true,
      tabindex: '-1',
      onclick: () => {
        if (this.destroyed || !tile._channel) return;
        this.playChannel(tile._channel);
      },
    });
    tile.addEventListener('click', () => {
      if (this.destroyed || this.view.ask || this.view.loading || this.view.player) return;
      if (Number.isInteger(tile._index)) {
        this.locatingAnchor = null;
        this.view.focus.open = false;
        this.liveFocus.gotoWall(tile._index);
        this.paint();
      }
    }, true);
    return tile;
  }

  acquireRow() {
    if (this.rowPool.length) return this.rowPool.pop();
    return el('div', { class: 'live-grid-row' });
  }

  renderWaiting() {
    this.waitingMode = true;
    this.view.waiting = true;
    this.liveFocus.set({ kinds: 0, total: 0 });
    this.emptyFullEl.hidden = true;
    this.emptyInlineEl.hidden = true;
    this.clearWall();
    const rows = Math.ceil(WAITING_TILES / TV_COLS);
    this.wallEl.style.height = `${rows * TV_ROW_STRIDE}px`;
    const now = new Date();
    for (let r = 0; r < rows; r++) {
      const rowEl = this.acquireRow();
      rowEl.style.top = `${r * TV_ROW_STRIDE}px`;
      const tiles = new Map();
      for (let c = 0; c < TV_COLS; c++) {
        const tile = this.acquireTile();
        tile._index = null;
        tile.removeAttribute('data-ctx');
        bindLiveTile(tile, null, now, { deferPic: true });
        tiles.set(c, tile);
        rowEl.append(tile);
      }
      this.mountedRows.set(r, { rowEl, tiles });
      this.wallEl.append(rowEl);
    }
    this.paint({ resetMove: true });
  }

  applyLoaded({ targetIndex = null, fromPlayer = false, snap = null, resetScroll = false, fetched = false, fromOpen = false, isUpdate = false } = {}) {
    const wasWaiting = this.waitingMode;
    this.waitingMode = false;
    this.view.waiting = false;
    const line = this.line;
    if (!line) return;

    const noChannelsAtAll = line.total === 0 && !line.lists.length;
    this.emptyFullEl.hidden = !noChannelsAtAll;
    this.windowEl.hidden = noChannelsAtAll;
    if (noChannelsAtAll) {
      this.clearWall();
      this.tracker.setChannels([], { fetched });
      this.paint({ resetMove: true });
      return;
    }

    if (isUpdate && !wasWaiting && !fromPlayer && !this.pendingMove && !resetScroll) {
      this.onLineUpdate();
      this.tracker.setChannels(this.visibleChannels(), { fetched });
      return;
    }

    const prevList = this.listItems[this.liveFocus.listCol]?.list ?? null;
    this.renderChips();
    this.emptyInlineEl.hidden = line.total > 0;
    this.wallEl.hidden = line.total === 0;

    if (fromPlayer && targetIndex !== null && line.total > 0) {
      this.liveFocus.gotoWall(targetIndex);
    } else if (this.pendingMove) {
      const move = this.pendingMove;
      this.pendingMove = null;
      if (move === 'kinds' && this.hasKindsRow()) this.liveFocus.gotoKinds(this.liveFocus.chosenKind);
      else if (line.total > 0) this.liveFocus.gotoWall(0);
    } else if (snap?.focus) {
      this.liveFocus.restore(snap.focus);
    } else if (resetScroll) {
      this.liveFocus.wallRow = 0;
      this.liveFocus.wallCol = 0;
      if (this.liveFocus.area === 'lists' && this.listItems[this.liveFocus.listCol]?.list !== line.list) {
        this.liveFocus.gotoLists(this.liveFocus.chosenList);
      } else if (this.liveFocus.area === 'kinds' && this.kindItems[this.liveFocus.kindCol]?.kind !== line.kind) {
        this.liveFocus.gotoKinds(this.liveFocus.chosenKind);
      }
    } else if (!fromOpen) {
      if (line.total > 0) this.liveFocus.gotoWall(0);
    } else if (prevList && prevList !== line.list && this.liveFocus.area === 'lists') {
      this.liveFocus.gotoLists(this.liveFocus.chosenList);
    }

    this.lastWallRow = this.liveFocus.wallRow;
    this.clearWall();
    this.syncWall({ fast: false, forceTracker: true, fetched });
    this.paint({ resetMove: true });
  }

  onLineUpdate() {
    if (!this.line || this.line.total === null) return;
    if (this.waitingMode) {
      this.applyLoaded({ fetched: true });
      return;
    }
    const line = this.line;
    const total = line.total;
    const wasWall = this.liveFocus.area === 'wall';
    const prevIdx = wasWall ? this.liveFocus.index : -1;
    const curTile = wasWall ? (this.mountedRows.get(this.liveFocus.wallRow)?.tiles.get(this.liveFocus.wallCol) ?? null) : null;
    const anchorId = wasWall ? (this.locatingAnchor?.id ?? curTile?._channel?.id ?? null) : null;
    const anchorIdx = this.locatingAnchor ? this.locatingAnchor.idx : prevIdx;

    syncSavedFromLine(line);
    const noChannelsAtAll = total === 0 && !line.lists.length;
    this.emptyFullEl.hidden = !noChannelsAtAll;
    this.windowEl.hidden = noChannelsAtAll;
    if (noChannelsAtAll) {
      this.clearLocate();
      this.clearWall();
      this.tracker.setChannels([]);
      this.paint({ resetMove: true });
      return;
    }

    this.renderChips();
    this.emptyInlineEl.hidden = total > 0;
    this.wallEl.hidden = total === 0;
    if (total === 0) {
      this.clearLocate();
      this.clearWall();
      this.wallEl.style.height = '0px';
      this.tracker.setChannels([]);
      this.paint({ resetMove: true });
      return;
    }

    // Keep the remote on the channel it stood on, or on the same place (clamped) when it is gone.
    if (wasWall) {
      const foundIdx = anchorId ? line.indexOf(anchorId) : -1;
      if (foundIdx >= 0) {
        this.clearLocate();
        this.liveFocus.gotoWall(foundIdx);
      } else {
        const samePlace = Math.min(Math.max(0, anchorIdx), total - 1);
        this.liveFocus.gotoWall(samePlace);
        const canLocate = Boolean(anchorId) && line.cards.size < total
          && !(this.locatedFor?.line === line && this.locatedFor?.version === line.version && this.locatedFor?.id === anchorId);
        if (canLocate) this.locateChannel(line, anchorId, anchorIdx);
      }
    }

    const rows = Math.ceil(total / TV_COLS);
    this.wallEl.style.height = `${rows * TV_ROW_STRIDE}px`;

    const now = new Date();
    const deferPic = Boolean(this.settleTimer);
    const [firstVis, lastVis] = this.visibleRowSpan();
    for (const [r, rec] of [...this.mountedRows]) {
      const rowLen = Math.max(0, Math.min(TV_COLS, total - r * TV_COLS));
      if (rowLen === 0) {
        for (const tile of rec.tiles.values()) {
          this.pics.drop(tile._pic);
          clearPic(tile._pic);
          tile.remove();
          this.tilePool.push(tile);
        }
        rec.tiles.clear();
        rec.rowEl.remove();
        this.rowPool.push(rec.rowEl);
        this.mountedRows.delete(r);
        continue;
      }
      const visible = r >= firstVis && r <= lastVis;
      for (let col = 0; col < rowLen; col++) {
        const idx = r * TV_COLS + col;
        const c = line.at(idx);
        let tile = rec.tiles.get(col);
        if (!tile) {
          tile = this.acquireTile();
          rec.tiles.set(col, tile);
          rec.rowEl.append(tile);
        }
        this.bindSlot(tile, idx, c, now, { deferPic, visible, keepOld: true });
      }
      for (let col = rowLen; col < TV_COLS; col++) {
        const extra = rec.tiles.get(col);
        if (extra) {
          this.pics.drop(extra._pic);
          clearPic(extra._pic);
          extra.remove();
          rec.tiles.delete(col);
          this.tilePool.push(extra);
        }
      }
    }

    this.lastWallRow = this.liveFocus.wallRow;
    this.syncWall({ fast: deferPic });
    const scrollY = this.liveFocus.area === 'wall' && this.liveFocus.wallRow >= 1
      ? this.chipsHeight() + (this.liveFocus.wallRow - 1) * TV_ROW_STRIDE
      : 0;
    this.body.style.transform = `translate3d(0,${-scrollY}px,0)`;
    if (this.listEls.length) {
      const col = this.liveFocus.area === 'lists' ? this.liveFocus.listCol : this.liveFocus.chosenList;
      this.slideTrack(this.listsTrack, this.listEls, col);
    }
    if (this.kindEls.length) {
      const col = this.liveFocus.area === 'kinds' ? this.liveFocus.kindCol : this.liveFocus.chosenKind;
      this.slideTrack(this.kindsTrack, this.kindEls, col);
    }
    this.syncFocusOnly();
    this.tracker.setChannels(this.visibleChannels());
  }

  bindSlot(tile, idx, c, now, { deferPic = false, visible = true, keepOld = false } = {}) {
    const prevId = tile._channel?.id ?? null;
    tile._index = idx;
    if (!c && keepOld && tile._channel) {
      if (!deferPic) {
        if (visible) this.pics.keep(tile._pic, tile._channel);
        else this.pics.drop(tile._pic);
      }
      return;
    }
    if (c && prevId === c.id) {
      updateLiveTile(tile, c, now);
      if (!deferPic) {
        if (visible) this.pics.keep(tile._pic, c);
        else this.pics.drop(tile._pic);
      }
    } else {
      if (prevId) this.pics.drop(tile._pic);
      bindLiveTile(tile, c, now, { deferPic });
      if (c && !deferPic) {
        if (visible) this.pics.keep(tile._pic, c);
        else this.pics.drop(tile._pic);
      }
    }
    if (c && this.line) {
      attachContext(tile, { kind: 'channel', channel: c, line: { list: this.line.list, kind: this.line.kind } });
    } else {
      tile.removeAttribute('data-ctx');
    }
  }

  syncPicsWindow(firstVis, lastVis, { fast = false } = {}) {
    for (const [r, rec] of this.mountedRows) {
      const onScreen = r >= firstVis && r <= lastVis;
      for (const tile of rec.tiles.values()) {
        if (!tile._channel) continue;
        if (onScreen) {
          if (!fast) this.pics.keep(tile._pic, tile._channel);
        } else {
          this.pics.drop(tile._pic);
        }
      }
    }
  }

  visibleRowSpan() {
    const totalRows = this.liveFocus.rows;
    if (!totalRows) return [0, -1];
    const focusRow = this.liveFocus.area === 'wall' ? this.liveFocus.wallRow : 0;
    const firstVis = focusRow <= 0 ? 0 : focusRow - 1;
    const lastVis = Math.min(totalRows - 1, firstVis + TV_SCREEN_ROWS - 1);
    return [firstVis, lastVis];
  }

  visibleRange() {
    if (!this.line || !this.line.total) return [0, 0];
    const [firstVis, lastVis] = this.visibleRowSpan();
    if (lastVis < firstVis) return [0, 0];
    return [firstVis * TV_COLS, Math.min(this.line.total, (lastVis + 1) * TV_COLS)];
  }

  syncWall({ fast = false, forceTracker = false, fetched = false } = {}) {
    const line = this.line;
    if (!line || line.total === null || line.total === 0) return;
    const total = line.total;
    const totalRows = Math.ceil(total / TV_COLS);
    this.wallEl.style.height = `${totalRows * TV_ROW_STRIDE}px`;

    const [firstVis, lastVis] = this.visibleRowSpan();
    const winStart = Math.max(0, firstVis - TV_BUF_ABOVE);
    const winEnd = Math.min(totalRows - 1, lastVis + TV_BUF_BELOW);

    // Recycle rows that left the window into rows entering the window.
    const reusable = [];
    for (const [r, rec] of [...this.mountedRows]) {
      if (r < winStart || r > winEnd) {
        for (const tile of rec.tiles.values()) this.pics.drop(tile._pic);
        this.mountedRows.delete(r);
        reusable.push(rec);
      }
    }

    const now = new Date();
    for (let r = winStart; r <= winEnd; r++) {
      if (this.mountedRows.has(r)) continue;
      const rec = reusable.pop() ?? { rowEl: this.acquireRow(), tiles: new Map() };
      rec.rowEl.style.top = `${r * TV_ROW_STRIDE}px`;
      const rowLen = Math.min(TV_COLS, total - r * TV_COLS);
      const visible = r >= firstVis && r <= lastVis;
      for (let col = 0; col < rowLen; col++) {
        let tile = rec.tiles.get(col);
        if (!tile) {
          tile = this.acquireTile();
          rec.tiles.set(col, tile);
          rec.rowEl.append(tile);
        }
        const idx = r * TV_COLS + col;
        this.bindSlot(tile, idx, line.at(idx), now, { deferPic: fast, visible });
      }
      for (let col = rowLen; col < TV_COLS; col++) {
        const extra = rec.tiles.get(col);
        if (extra) {
          this.pics.drop(extra._pic);
          clearPic(extra._pic);
          extra.remove();
          rec.tiles.delete(col);
          this.tilePool.push(extra);
        }
      }
      if (!rec.rowEl.parentNode) this.wallEl.append(rec.rowEl);
      this.mountedRows.set(r, rec);
    }

    for (const leftover of reusable) {
      for (const tile of leftover.tiles.values()) {
        clearPic(tile._pic);
        tile.remove();
        this.tilePool.push(tile);
      }
      leftover.tiles.clear();
      leftover.rowEl.remove();
      this.rowPool.push(leftover.rowEl);
    }

    this.syncPicsWindow(firstVis, lastVis, { fast });

    if (fast) {
      clearTimeout(this.settleTimer);
      this.settleTimer = setTimeout(() => {
        this.settleTimer = null;
        if (!this.destroyed) this.hydrateVisiblePics();
      }, SETTLE_MS);
    }

    // Ask two screens ahead in the direction of travel.
    const ahead = TV_SCREEN_ROWS * 2;
    const needFrom = this.moveDir >= 0 ? Math.max(0, winStart) * TV_COLS : Math.max(0, winStart - ahead) * TV_COLS;
    const needTo = this.moveDir >= 0 ? Math.min(total, (winEnd + 1 + ahead) * TV_COLS) : Math.min(total, (winEnd + 1) * TV_COLS);
    line.need(needFrom, needTo);

    const visKey = `${line.list}:${line.kind}:${firstVis}:${lastVis}`;
    if (forceTracker || visKey !== this.lastVisKey) {
      this.lastVisKey = visKey;
      this.tracker.setChannels(this.visibleChannels(), { fetched });
    }
  }

  hydrateVisiblePics() {
    if (!this.line) return;
    const [firstVis, lastVis] = this.visibleRowSpan();
    for (const [r, rec] of this.mountedRows) {
      const onScreen = r >= firstVis && r <= lastVis;
      for (const tile of rec.tiles.values()) {
        if (!tile._channel) continue;
        if (onScreen) {
          this.pics.keep(tile._pic, tile._channel);
        } else {
          this.pics.drop(tile._pic);
          if (!tile._pic.live.id) showLive(tile._pic, tile._channel);
        }
      }
    }
    this.syncStandPic();
  }

  syncStandPic() {
    if (this.view.focus?.open || this.liveFocus.area !== 'wall' || this.settleTimer) {
      this.pics.stand(null);
      return;
    }
    const tile = this.mountedRows.get(this.liveFocus.wallRow)?.tiles.get(this.liveFocus.wallCol) ?? null;
    this.pics.stand(tile?._channel ? tile._pic : null);
  }

  syncFocusOnly() {
    const { view, liveFocus } = this;
    const open = Boolean(view.focus?.open);
    view.railOpen = open;
    view.railEl?.classList.toggle('is-open', open);
    this.syncAsleep();

    let targetEl = null;
    if (open) {
      targetEl = view.railEls[view.focus.at] ?? null;
    } else if (this.line && this.line.total === 0 && !this.line.lists.length) {
      targetEl = null;
    } else if (this.waitingMode) {
      if (liveFocus.area === 'lists' && this.listEls.length) targetEl = this.listEls[liveFocus.listCol] ?? null;
      else if (liveFocus.area === 'kinds' && this.kindEls.length) targetEl = this.kindEls[liveFocus.kindCol] ?? null;
    } else if (liveFocus.area === 'lists') {
      targetEl = this.listEls[liveFocus.listCol] ?? null;
    } else if (liveFocus.area === 'kinds') {
      targetEl = this.kindEls[liveFocus.kindCol] ?? null;
    } else if (liveFocus.area === 'wall') {
      targetEl = this.mountedRows.get(liveFocus.wallRow)?.tiles.get(liveFocus.wallCol) ?? null;
    }
    view.mark(targetEl);
    this.syncStandPic();
  }

  paint({ resetMove = false } = {}) {
    if (this.destroyed) return;
    const { view, liveFocus } = this;
    const open = Boolean(view.focus?.open);

    let fast = false;
    if (resetMove) {
      this.lastMoveAt = 0;
    } else if (!open && liveFocus.area === 'wall' && !this.waitingMode) {
      const nowMs = Date.now();
      fast = this.lastMoveAt > 0 && (nowMs - this.lastMoveAt) < FAST_MS;
      this.lastMoveAt = nowMs;
      if (liveFocus.wallRow !== this.lastWallRow) {
        this.moveDir = liveFocus.wallRow > this.lastWallRow ? 1 : -1;
        this.lastWallRow = liveFocus.wallRow;
      }
    }

    if (!this.waitingMode && this.line && this.line.total > 0) {
      this.syncWall({ fast });
    }

    // Whole page scrolls up once past the first row of tiles so chips leave the screen.
    const scrollY = liveFocus.area === 'wall' && liveFocus.wallRow >= 1
      ? this.chipsHeight() + (liveFocus.wallRow - 1) * TV_ROW_STRIDE
      : 0;
    this.body.style.transform = `translate3d(0,${-scrollY}px,0)`;

    if (this.listEls.length) {
      const col = liveFocus.area === 'lists' ? liveFocus.listCol : liveFocus.chosenList;
      this.slideTrack(this.listsTrack, this.listEls, col);
    }
    if (this.kindEls.length) {
      const col = liveFocus.area === 'kinds' ? liveFocus.kindCol : liveFocus.chosenKind;
      this.slideTrack(this.kindsTrack, this.kindEls, col);
    }

    this.syncFocusOnly();

    // Schedule delayed chip choice (CHIP_MS) when standing on an unchosen chip.
    if (open || liveFocus.area === 'wall' || !this.line) {
      this.clearPendingChip();
    } else if (liveFocus.area === 'lists') {
      const item = this.listItems[liveFocus.listCol];
      if (item && item.list !== this.line.list) {
        if (this.pendingChip?.row !== 'lists' || this.pendingChip?.value !== item.list) {
          this.clearPendingChip();
          this.pendingChip = { row: 'lists', value: item.list };
          this.chipTimer = setTimeout(() => {
            this.chipTimer = null;
            this.pendingChip = null;
            if (!this.destroyed) this.chooseList(item.list);
          }, CHIP_MS);
        }
      } else {
        this.clearPendingChip();
      }
    } else if (liveFocus.area === 'kinds') {
      const item = this.kindItems[liveFocus.kindCol];
      if (item && item.kind !== this.line.kind) {
        if (this.pendingChip?.row !== 'kinds' || this.pendingChip?.value !== item.kind) {
          this.clearPendingChip();
          this.pendingChip = { row: 'kinds', value: item.kind };
          this.chipTimer = setTimeout(() => {
            this.chipTimer = null;
            this.pendingChip = null;
            if (!this.destroyed) this.chooseKind(item.kind);
          }, CHIP_MS);
        }
      } else {
        this.clearPendingChip();
      }
    }
  }

  beforeKey(name) {
    this.locatingAnchor = null;
    if (this.number.isTyping) {
      if (name === 'enter') { this.number.enter(); return true; }
      if (name === 'back') { this.number.cancel(); return true; }
      this.number.cancel();
    }
    if (this.view.focus?.open) return false;
    if (name === 'back') {
      this.clearPendingChip();
      this.pendingMove = null;
      return false;
    }
    if (name === 'left' || name === 'right' || name === 'up') this.pendingMove = null;
    if (this.pendingChip && (name === 'enter' || name === 'down')) {
      const { row, value } = this.pendingChip;
      if (row === 'lists') this.chooseList(value, { moveTo: name === 'down' ? 'kinds' : null });
      else this.chooseKind(value, { moveTo: name === 'down' ? 'wall' : null });
      return true;
    }
    return false;
  }

  type(key) {
    if (this.view.ask || this.view.loading || this.view.focus?.open) return false;
    return this.number.type(key);
  }

  peel() {
    return this.number.cancel();
  }

  toTop() {
    this.view.focus.open = false;
    if (this.liveFocus.total > 0) this.liveFocus.gotoWall(0);
    else if (this.liveFocus.lists > 0) this.liveFocus.gotoLists(this.liveFocus.chosenList);
    this.paint({ resetMove: true });
  }

  tick(now = new Date()) {
    for (const rec of this.mountedRows.values()) {
      for (const tile of rec.tiles.values()) {
        if (tile._channel) updateLiveTile(tile, tile._channel, now);
      }
    }
  }

  snapshot() {
    return {
      focus: this.liveFocus.snapshot(),
      live: this.line ? { list: this.line.list, kind: this.line.kind } : null,
      channel: this.focusedChannel()?.id ?? null,
    };
  }

  destroy() {
    this.clearPendingChip();
    this.number.cancel();
    super.destroy();
  }
}

// ---------------------------------------------------------------------------
// Desktop Live TV: heading, wrapping chips, virtualized auto-column grid.
// ---------------------------------------------------------------------------

export class DesktopLiveView extends LivePageBase {
  constructor(view, route, snap) {
    super(view, route);
    this.listItems = [];
    this.kindItems = [];
    this.listsKey = '';
    this.kindsKey = '';
    this.nodes = new Map(); // index -> card-box
    this.pool = [];
    this.waitingMode = false;
    this.startIdx = -1;
    this.endIdx = -1;
    this.cols = 4;
    this.tileH = 212;
    this.rowH = 236;
    this.gridTop = 180;
    this.lastScrollAt = 0;
    this.lastScrollTop = 0;
    this.scrollDir = 1;
    this.lastVisKey = '';
    this.evictedFocusIdx = null;
    this.evictedFocusCol = 0;
    this.onResize = null;
    this.onGridKey = null;

    this.buildDom();
    this.start(snap);
  }

  buildDom() {
    const { view } = this;
    view.el.classList.add('is-live-browse', 'is-live-grid');
    this.headingEl = el('h1', { class: 'live-heading' }, tr('menu.live'));
    this.listsEl = el('div', { class: 'live-chips live-chips-lists', role: 'group', 'aria-label': tr('menu.live'), hidden: true });
    this.kindsEl = el('div', { class: 'live-chips live-chips-kinds', role: 'group', hidden: true });
    this.chipsWrap = el('div', { class: 'live-chips-wrap', hidden: true }, this.listsEl, this.kindsEl);
    this.topPad = el('div', { class: 'live-pad' });
    this.gridEl = el('div', { class: 'live-grid', tabindex: '-1' });
    this.botPad = el('div', { class: 'live-pad' });
    this.emptyInlineEl = el('p', { class: 'live-empty-msg', hidden: true }, tr('live.empty'));
    this.scroller = el('div', { class: 'desk-page desk-live' },
      this.headingEl, this.chipsWrap, this.topPad, this.gridEl, this.botPad, this.emptyInlineEl);
    this.emptyFullEl = el('div', { class: 'empty', hidden: true }, el('h1', {}, tr('menu.live')), el('p', {}, tr('live.empty')));
    view.scroller = this.scroller;
    view.el.append(this.scroller, this.emptyFullEl, view.rail());

    this.scroller.addEventListener('scroll', () => this.onScroll(), { passive: true });
    this.scroller.addEventListener('pointerdown', () => { this.locatingAnchor = null; });
    this.onResize = () => {
      this.measureLayout();
      this.syncVisible({ force: true });
    };
    this.onGridKey = (event) => this.handleGridKey(event);
    addEventListener('resize', this.onResize);
    addEventListener('keydown', this.onGridKey, true);
    this.measureLayout();
  }

  measureLayout() {
    const scrollerW = this.scroller?.clientWidth || 0;
    const rawW = scrollerW >= DESK_TILE_MIN ? scrollerW : (globalThis.innerWidth || 1280);
    const gridW = Math.max(DESK_TILE_MIN, rawW - 148);
    const cols = Math.max(1, Math.floor((gridW + DESK_GAP_X) / (DESK_TILE_MIN + DESK_GAP_X)));
    const tileW = (gridW - (cols - 1) * DESK_GAP_X) / cols;
    const picH = Math.round((tileW * 9) / 16);
    this.cols = cols;
    this.tileH = picH + DESK_META_H;
    this.rowH = this.tileH + DESK_GAP_Y;
    this.gridEl.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;
    this.gridEl.style.gridAutoRows = `${this.tileH}px`;
    const offset = this.topPad?.offsetTop || 0;
    this.gridTop = offset > 0 ? offset : (this.kindsEl.hidden ? 148 : 192);
  }

  viewportH() {
    const h = this.scroller?.clientHeight || 0;
    return Math.max(600, h >= 200 ? h : (globalThis.innerHeight || 800));
  }

  initialFrom(snap) {
    const top = snap?.live?.scroll ?? snap?.scroll ?? 0;
    if (!top) return 0;
    return Math.max(0, Math.floor(Math.max(0, top - this.gridTop) / this.rowH) * this.cols);
  }

  renderChips() {
    const line = this.line;
    if (!line || !line.lists.length) {
      this.chipsWrap.hidden = true;
      this.listsEl.hidden = true;
      this.kindsEl.hidden = true;
      this.listItems = [];
      this.kindItems = [];
      this.listsKey = '';
      this.kindsKey = '';
      return;
    }
    this.chipsWrap.hidden = false;
    this.listsEl.hidden = false;

    const nextListsKey = listsSig(line.lists);
    if (nextListsKey !== this.listsKey) {
      this.listsKey = nextListsKey;
      this.listItems = line.lists;
      this.listsEl.replaceChildren(...this.listItems.map((item) => el('button', {
        type: 'button',
        class: 'chip live-chip',
        'data-list': item.list,
        onclick: () => this.chooseList(item.list),
      }, listName(item.list))));
    }

    const showKinds = line.kinds.length > 1;
    this.kindsEl.hidden = !showKinds;
    if (showKinds) {
      this.kindsEl.setAttribute('aria-label', listName(line.list));
      const nextKindsKey = kindsSig(line.kinds);
      if (nextKindsKey !== this.kindsKey) {
        this.kindsKey = nextKindsKey;
        this.kindItems = line.kinds;
        this.kindsEl.replaceChildren(...this.kindItems.map((item) => el('button', {
          type: 'button',
          class: 'chip live-chip',
          'data-kind': item.kind,
          onclick: () => this.chooseKind(item.kind),
        }, kindLabel(item.kind))));
      }
    } else {
      this.kindItems = [];
      this.kindsKey = '';
      this.kindsEl.replaceChildren();
    }

    for (const btn of this.listsEl.children) {
      const on = btn.dataset.list === line.list;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    }
    for (const btn of this.kindsEl.children) {
      const on = btn.dataset.kind === line.kind;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    }
    this.measureLayout();
  }

  chooseList(list) {
    rememberList(list, this.profileId);
    this.scroller.scrollTo(0, 0);
    for (const btn of this.listsEl.children) {
      const on = btn.dataset.list === list;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    }
    if (list === MINE) this.kindsEl.hidden = true;
    if (this.line && this.line.list === list && this.line.kind === ALL && this.line.total !== null) {
      this.syncVisible({ force: true });
      return;
    }
    this.scrollDir = 1;
    this.loadLine(list, ALL, { fromPlayer: false, resetScroll: true });
  }

  chooseKind(kind) {
    if (!this.line) return;
    this.scroller.scrollTo(0, 0);
    for (const btn of this.kindsEl.children) {
      const on = btn.dataset.kind === kind;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
    }
    if (this.line.kind === kind && this.line.total !== null) {
      this.syncVisible({ force: true });
      return;
    }
    this.scrollDir = 1;
    this.loadLine(this.line.list, kind, { fromPlayer: false, resetScroll: true });
  }

  acquireBox() {
    if (this.pool.length) return this.pool.pop();
    const tile = liveTile(null, new Date(), {
      deferPic: true,
      onclick: () => {
        if (this.destroyed || !tile._channel) return;
        tile.focus({ preventScroll: true });
        this.playChannel(tile._channel);
      },
    });
    tile.addEventListener('mouseenter', () => {
      if (tile._channel && !this.settleTimer) this.pics.stand(tile._pic);
    });
    tile.addEventListener('mouseleave', () => {
      if (this.pics.near === tile._pic) this.pics.stand(null);
    });
    tile.addEventListener('focus', () => {
      if (tile._channel && !this.settleTimer) this.pics.stand(tile._pic);
    });
    const box = withDots(tile, { kind: 'channel', channel: { name: '' } }, this.view);
    box._tile = tile;
    box._dots = box.querySelector('.card-dots');
    return box;
  }

  bindBox(box, idx, c, now, { deferPic = false, visible = true, keepOld = false } = {}) {
    const tile = box._tile;
    const prevId = tile._channel?.id ?? null;
    tile._index = idx;
    if (!c && keepOld && tile._channel) {
      if (!deferPic) {
        if (visible) this.pics.keep(tile._pic, tile._channel);
        else this.pics.drop(tile._pic);
      }
      return;
    }
    if (c && prevId === c.id) {
      updateLiveTile(tile, c, now);
      if (!deferPic) {
        if (visible) this.pics.keep(tile._pic, c);
        else this.pics.drop(tile._pic);
      }
    } else {
      if (prevId) this.pics.drop(tile._pic);
      bindLiveTile(tile, c, now, { deferPic });
      if (c && !deferPic) {
        if (visible) this.pics.keep(tile._pic, c);
        else this.pics.drop(tile._pic);
      }
    }
    if (c && this.line) {
      attachContext(tile, { kind: 'channel', channel: c, line: { list: this.line.list, kind: this.line.kind } });
      box._dots.hidden = false;
      box._dots.setAttribute('aria-label', tr('watching.menu', { title: c.name }));
    } else {
      tile.removeAttribute('data-ctx');
      box._dots.hidden = true;
    }
  }

  syncPicsWindow(visStart, visEnd, { fast = false } = {}) {
    for (const [idx, box] of this.nodes) {
      const tile = box._tile;
      if (!tile._channel) continue;
      if (idx >= visStart && idx < visEnd) {
        if (!fast) this.pics.keep(tile._pic, tile._channel);
      } else {
        this.pics.drop(tile._pic);
      }
    }
  }

  isIndexInView(idx) {
    const tileTop = this.gridTop + Math.floor(idx / this.cols) * this.rowH;
    const scrollTop = this.scroller.scrollTop || 0;
    return tileTop >= scrollTop && tileTop + this.tileH <= scrollTop + this.viewportH();
  }

  scrollIndexIntoView(idx) {
    if (this.isIndexInView(idx)) return;
    const row = Math.floor(idx / this.cols);
    this.scroller.scrollTo(0, row <= 0 ? 0 : Math.max(0, this.gridTop + (row - 1) * this.rowH));
  }

  handleGridKey(event) {
    if (this.destroyed || this.view.ask || this.view.loading || this.view.player) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const key = event.key;
    if (key === 'ArrowUp' || key === 'ArrowDown' || key === 'ArrowLeft' || key === 'ArrowRight') {
      this.locatingAnchor = null;
    }
    if (document.activeElement !== this.gridEl) return;
    if (key !== 'ArrowUp' && key !== 'ArrowDown' && key !== 'ArrowLeft' && key !== 'ArrowRight') return;
    const target = this.nearestVisibleTile();
    if (!target) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    target.focus({ preventScroll: true });
  }

  nearestVisibleTile() {
    if (!this.line || !this.line.total) return null;
    const total = this.line.total;
    const [visStart, visEnd] = this.visibleRange();
    if (visEnd <= visStart) return null;
    const firstRow = Math.floor(visStart / this.cols);
    const lastRow = Math.floor((visEnd - 1) / this.cols);
    const col = Number.isInteger(this.evictedFocusCol) ? Math.min(this.evictedFocusCol, this.cols - 1) : 0;
    const wantRow = this.evictedFocusIdx !== null && this.evictedFocusIdx >= visEnd ? lastRow : firstRow;
    const goal = Math.min(total - 1, Math.max(visStart, wantRow * this.cols + col));
    let best = null;
    let bestDist = Infinity;
    for (let i = visStart; i < visEnd; i++) {
      const tile = this.nodes.get(i)?._tile;
      if (!tile || tile.hasAttribute('disabled')) continue;
      const d = Math.abs(i - goal);
      if (d < bestDist) { bestDist = d; best = tile; }
    }
    if (best) return best;
    for (const [i, box] of this.nodes) {
      const tile = box._tile;
      if (!tile || tile.hasAttribute('disabled')) continue;
      const d = Math.abs(i - goal);
      if (d < bestDist) { bestDist = d; best = tile; }
    }
    return best;
  }

  clearGrid() {
    for (const box of this.nodes.values()) {
      this.pics.drop(box._tile._pic);
      clearPic(box._tile._pic);
      box.remove();
      this.pool.push(box);
    }
    this.nodes.clear();
    this.startIdx = -1;
    this.endIdx = -1;
    this.pics.stand(null);
  }

  renderWaiting() {
    this.waitingMode = true;
    this.view.waiting = true;
    this.emptyFullEl.hidden = true;
    this.emptyInlineEl.hidden = true;
    this.clearGrid();
    this.topPad.style.height = '0px';
    this.botPad.style.height = '0px';
    const now = new Date();
    const boxes = [];
    for (let i = 0; i < WAITING_TILES; i++) {
      const box = this.acquireBox();
      this.bindBox(box, null, null, now, { deferPic: true, visible: false });
      this.nodes.set(i, box);
      boxes.push(box);
    }
    this.gridEl.replaceChildren(...boxes);
  }

  applyLoaded({ targetIndex = null, fromPlayer = false, snap = null, resetScroll = false, fetched = false, isUpdate = false } = {}) {
    const wasWaiting = this.waitingMode;
    this.waitingMode = false;
    this.view.waiting = false;
    const line = this.line;
    if (!line) return;

    const noChannelsAtAll = line.total === 0 && !line.lists.length;
    this.emptyFullEl.hidden = !noChannelsAtAll;
    this.scroller.hidden = noChannelsAtAll;
    if (noChannelsAtAll) {
      this.clearGrid();
      this.tracker.setChannels([], { fetched });
      return;
    }

    if (isUpdate && !wasWaiting && !fromPlayer && !resetScroll) {
      this.onLineUpdate();
      this.tracker.setChannels(this.visibleChannels(), { fetched });
      return;
    }

    this.renderChips();
    this.emptyInlineEl.hidden = line.total > 0;
    this.gridEl.hidden = line.total === 0;
    if (line.total === 0) {
      this.clearGrid();
      this.topPad.style.height = '0px';
      this.botPad.style.height = '0px';
      this.tracker.setChannels([], { fetched });
      return;
    }

    if (resetScroll) {
      this.scroller.scrollTo(0, 0);
    } else if (fromPlayer && targetIndex !== null) {
      const sameLine = snap?.live?.list === line.list && snap?.live?.kind === line.kind;
      const baseScroll = sameLine ? (snap?.live?.scroll ?? snap?.scroll ?? 0) : 0;
      this.scroller.scrollTo(0, baseScroll);
      this.scrollIndexIntoView(targetIndex);
    } else if (snap) {
      const prevScroll = snap?.live?.scroll ?? snap?.scroll ?? 0;
      if (prevScroll > 0) this.scroller.scrollTo(0, prevScroll);
    }

    this.clearGrid();
    this.syncVisible({ force: true, fetched });

    if (fromPlayer && targetIndex !== null) {
      this.nodes.get(targetIndex)?._tile?.focus({ preventScroll: true });
    } else if (snap?.live?.channel) {
      for (const box of this.nodes.values()) {
        if (box._tile.dataset.channel === snap.live.channel) {
          box._tile.focus({ preventScroll: true });
          break;
        }
      }
    }
  }

  onLineUpdate() {
    if (!this.line || this.line.total === null) return;
    if (this.waitingMode) {
      this.applyLoaded({ fetched: true });
      return;
    }
    const line = this.line;
    const total = line.total;
    const activeTile = document.activeElement?.closest?.('.live-tile') ?? null;
    const hadTileFocus = Boolean(activeTile && this.gridEl.contains(activeTile));
    const prevIdx = hadTileFocus && Number.isInteger(activeTile._index) ? activeTile._index : -1;
    const wasInView = prevIdx >= 0 && this.isIndexInView(prevIdx);
    const anchorId = hadTileFocus ? (this.locatingAnchor?.id ?? activeTile._channel?.id ?? null) : null;
    const anchorIdx = this.locatingAnchor ? this.locatingAnchor.idx : prevIdx;

    syncSavedFromLine(line);
    const noChannelsAtAll = total === 0 && !line.lists.length;
    this.emptyFullEl.hidden = !noChannelsAtAll;
    this.scroller.hidden = noChannelsAtAll;
    if (noChannelsAtAll) {
      this.clearLocate();
      this.clearGrid();
      this.tracker.setChannels([]);
      return;
    }

    this.renderChips();
    this.emptyInlineEl.hidden = total > 0;
    this.gridEl.hidden = total === 0;
    if (total === 0) {
      this.clearLocate();
      this.clearGrid();
      this.topPad.style.height = '0px';
      this.botPad.style.height = '0px';
      if (hadTileFocus) this.listsEl.querySelector('.live-chip.is-current, .live-chip')?.focus({ preventScroll: true });
      this.tracker.setChannels([]);
      return;
    }

    let focusIdx = null;
    if (hadTileFocus) {
      const foundIdx = anchorId ? line.indexOf(anchorId) : -1;
      if (foundIdx >= 0) {
        this.clearLocate();
        focusIdx = foundIdx;
      } else {
        focusIdx = Math.min(Math.max(0, anchorIdx), total - 1);
        const canLocate = Boolean(anchorId) && line.cards.size < total
          && !(this.locatedFor?.line === line && this.locatedFor?.version === line.version && this.locatedFor?.id === anchorId);
        if (canLocate) this.locateChannel(line, anchorId, anchorIdx);
      }
    }

    // Goes along with a channel that moved while it was in view. A page somebody scrolled on with the mouse stays put.
    if (focusIdx !== null && focusIdx !== prevIdx && wasInView) this.scrollIndexIntoView(focusIdx);

    const now = new Date();
    const deferPic = Boolean(this.settleTimer);
    const [visStart, visEnd] = this.visibleRange();
    for (const [idx, box] of this.nodes) {
      if (idx < total) this.bindBox(box, idx, line.at(idx), now, { deferPic, visible: idx >= visStart && idx < visEnd, keepOld: true });
    }
    this.syncVisible({ force: true, fast: deferPic });

    if (focusIdx !== null) {
      const target = this.nodes.get(focusIdx)?._tile ?? null;
      if (target && document.activeElement !== target) target.focus({ preventScroll: true });
    }
  }

  onScroll() {
    if (this.waitingMode || !this.line || !this.line.total) return;
    this.locatingAnchor = null;
    const nowMs = Date.now();
    const top = this.scroller.scrollTop || 0;
    if (top !== this.lastScrollTop) this.scrollDir = top > this.lastScrollTop ? 1 : -1;
    const fast = this.lastScrollAt > 0 && (nowMs - this.lastScrollAt) < FAST_MS && Math.abs(top - this.lastScrollTop) > 40;
    this.lastScrollAt = nowMs;
    this.lastScrollTop = top;
    this.syncVisible({ fast });
  }

  visibleRange() {
    if (!this.line || !this.line.total) return [0, 0];
    const total = this.line.total;
    const totalRows = Math.ceil(total / this.cols);
    const scrollTop = this.scroller.scrollTop || 0;
    const vh = this.viewportH();
    const relTop = scrollTop - this.gridTop;
    const visStart = Math.max(0, Math.floor(relTop / this.rowH));
    const visEnd = Math.min(totalRows, Math.ceil((relTop + vh) / this.rowH));
    return [visStart * this.cols, Math.min(total, visEnd * this.cols)];
  }

  syncVisible({ force = false, fast = false, fetched = false } = {}) {
    const line = this.line;
    if (this.waitingMode || !line || !line.total) return;
    const total = line.total;
    const cols = this.cols;
    const totalRows = Math.ceil(total / cols);
    const vh = this.viewportH();
    const maxScroll = Math.max(0, this.gridTop + totalRows * this.rowH - vh);
    if ((this.scroller.scrollTop || 0) > maxScroll) this.scroller.scrollTo(0, maxScroll);
    const scrollTop = this.scroller.scrollTop || 0;
    const relTop = scrollTop - this.gridTop;
    const visStartRow = Math.max(0, Math.floor(relTop / this.rowH));
    const visEndRow = Math.min(totalRows, Math.ceil((relTop + vh) / this.rowH));
    const visStartIdx = visStartRow * cols;
    const visEndIdx = Math.min(total, visEndRow * cols);
    const bufStartRow = Math.max(0, visStartRow - DESK_BUF_ROWS);
    const bufEndRow = Math.min(totalRows, visEndRow + DESK_BUF_ROWS);
    const startIdx = bufStartRow * cols;
    const endIdx = Math.min(total, bufEndRow * cols);

    const screenRows = Math.max(1, Math.ceil(vh / this.rowH));
    const ahead = screenRows * 2;
    const needFrom = this.scrollDir >= 0 ? startIdx : Math.max(0, (visStartRow - ahead) * cols);
    const needTo = this.scrollDir >= 0 ? Math.min(total, (visEndRow + ahead) * cols) : endIdx;
    line.need(needFrom, needTo);

    const visKey = `${line.list}:${line.kind}:${visStartRow}:${visEndRow}`;
    if (!force && startIdx === this.startIdx && endIdx === this.endIdx) {
      if (visKey !== this.lastVisKey) {
        this.syncPicsWindow(visStartIdx, visEndIdx, { fast });
        this.lastVisKey = visKey;
        this.tracker.setChannels(this.visibleChannels(), { fetched });
      }
      return;
    }
    this.startIdx = startIdx;
    this.endIdx = endIdx;

    this.topPad.style.height = `${bufStartRow * this.rowH}px`;
    this.botPad.style.height = `${Math.max(0, totalRows - bufEndRow) * this.rowH}px`;

    // Evict every out-of-window tile, including a focused one (park focus on the grid itself without scrolling).
    for (const [idx, box] of [...this.nodes]) {
      if (idx < startIdx || idx >= endIdx) {
        if (box.contains(document.activeElement)) {
          this.evictedFocusIdx = idx;
          this.evictedFocusCol = idx % cols;
          this.gridEl.focus({ preventScroll: true });
        }
        this.pics.drop(box._tile._pic);
        clearPic(box._tile._pic);
        box.remove();
        this.nodes.delete(idx);
        this.pool.push(box);
      }
    }

    // Add only new tiles in order without touching DOM nodes that stay mounted.
    const now = new Date();
    let pos = 0;
    for (let i = startIdx; i < endIdx; i++) {
      let box = this.nodes.get(i);
      if (!box) {
        box = this.acquireBox();
        this.bindBox(box, i, line.at(i), now, { deferPic: fast, visible: i >= visStartIdx && i < visEndIdx });
        this.nodes.set(i, box);
      }
      const cur = this.gridEl.children[pos] ?? null;
      if (cur !== box) {
        if (cur) cur.before(box);
        else this.gridEl.append(box);
      }
      pos += 1;
    }

    this.syncPicsWindow(visStartIdx, visEndIdx, { fast });

    if (fast) {
      clearTimeout(this.settleTimer);
      this.settleTimer = setTimeout(() => {
        this.settleTimer = null;
        if (!this.destroyed) this.hydrateVisiblePics();
      }, SETTLE_MS);
    }

    if (force || fetched || visKey !== this.lastVisKey) {
      this.lastVisKey = visKey;
      this.tracker.setChannels(this.visibleChannels(), { fetched });
    }
  }

  hydrateVisiblePics() {
    const [visStart, visEnd] = this.visibleRange();
    for (const [idx, box] of this.nodes) {
      const tile = box._tile;
      if (!tile._channel) continue;
      if (idx >= visStart && idx < visEnd) {
        this.pics.keep(tile._pic, tile._channel);
      } else {
        this.pics.drop(tile._pic);
        if (!tile._pic.live.id) showLive(tile._pic, tile._channel);
      }
    }
  }

  tick(now = new Date()) {
    for (const box of this.nodes.values()) {
      if (box._tile._channel) updateLiveTile(box._tile, box._tile._channel, now);
    }
  }

  snapshot() {
    if (!this.line) return null;
    const active = document.activeElement?.closest?.('.live-tile');
    return {
      list: this.line.list,
      kind: this.line.kind,
      scroll: this.scroller?.scrollTop ?? 0,
      channel: active?.dataset?.channel ?? null,
    };
  }

  destroy() {
    if (this.onResize) {
      removeEventListener('resize', this.onResize);
      this.onResize = null;
    }
    if (this.onGridKey) {
      removeEventListener('keydown', this.onGridKey, true);
      this.onGridKey = null;
    }
    super.destroy();
  }
}

// ---------------------------------------------------------------------------
// Phone Live TV: heading, two scrollable chip rows, 96px virtualized rows.
// ---------------------------------------------------------------------------

function scrollChipIntoView(rowEl, chipEl) {
  if (!rowEl || !chipEl) return;
  const left = chipEl.offsetLeft || 0;
  const width = chipEl.offsetWidth || 0;
  const viewW = rowEl.clientWidth || 0;
  if (!viewW || !width) return;
  if (left < rowEl.scrollLeft + 18 || left + width > rowEl.scrollLeft + viewW - 18) {
    rowEl.scrollLeft = Math.max(0, Math.round(left - (viewW - width) / 2));
  }
}

export class PhoneLiveView extends LivePageBase {
  constructor(view, route, snap) {
    super(view, route);
    this.listItems = [];
    this.kindItems = [];
    this.listsKey = '';
    this.kindsKey = '';
    this.nodes = new Map(); // index -> channel-item
    this.pool = [];
    this.waitingMode = false;
    this.startIdx = -1;
    this.endIdx = -1;
    this.listTop = 148;
    this.lastScrollAt = 0;
    this.lastScrollTop = 0;
    this.scrollDir = 1;
    this.lastVisKey = '';
    this.onResize = null;

    this.buildDom();
    this.start(snap);
  }

  buildDom() {
    const { view } = this;
    this.headingEl = el('h1', {}, tr('menu.live'));
    this.listsEl = el('div', { class: 'chips live-chips live-chips-lists', role: 'group', 'aria-label': tr('menu.live'), hidden: true });
    this.kindsEl = el('div', { class: 'chips live-chips live-chips-kinds', role: 'group', hidden: true });
    this.chipsWrap = el('div', { class: 'live-chips-wrap', hidden: true }, this.listsEl, this.kindsEl);
    this.topPad = el('div', { class: 'live-pad' });
    this.sliceEl = el('div', { class: 'live-slice' });
    this.botPad = el('div', { class: 'live-pad' });
    this.listEl = el('div', { class: 'live-rows' }, this.topPad, this.sliceEl, this.botPad);
    this.emptyEl = el('p', { class: 'empty live-empty-msg', hidden: true }, tr('live.empty'));

    view.page('live', this.headingEl, this.chipsWrap, this.listEl, this.emptyEl);
    this.scroller = view.scroller;
    this.scroller.addEventListener('scroll', () => this.onScroll(), { passive: true });
    this.onResize = () => {
      this.measureTop();
      this.syncVisible({ force: true });
    };
    addEventListener('resize', this.onResize);
  }

  viewportH() {
    const h = this.scroller?.clientHeight || 0;
    return Math.max(500, h >= 200 ? h : (globalThis.innerHeight || 844));
  }

  measureTop() {
    const offset = this.topPad?.offsetTop || 0;
    this.listTop = offset > 0 ? offset : (this.kindsEl.hidden ? 102 : 148);
  }

  initialFrom(snap) {
    const top = snap?.live?.scroll ?? snap?.scroll ?? 0;
    if (!top) return 0;
    return Math.max(0, Math.floor(Math.max(0, top - this.listTop) / PHONE_ROW_H));
  }

  renderChips() {
    const line = this.line;
    if (!line || !line.lists.length) {
      this.chipsWrap.hidden = true;
      this.listsEl.hidden = true;
      this.kindsEl.hidden = true;
      this.listItems = [];
      this.kindItems = [];
      this.listsKey = '';
      this.kindsKey = '';
      return;
    }
    this.chipsWrap.hidden = false;
    this.listsEl.hidden = false;

    const nextListsKey = listsSig(line.lists);
    if (nextListsKey !== this.listsKey) {
      this.listsKey = nextListsKey;
      this.listItems = line.lists;
      this.listsEl.replaceChildren(...this.listItems.map((item) => el('button', {
        type: 'button',
        class: 'chip live-chip',
        'data-list': item.list,
        onclick: () => this.chooseList(item.list),
      }, listName(item.list))));
    }

    const showKinds = line.kinds.length > 1;
    this.kindsEl.hidden = !showKinds;
    if (showKinds) {
      this.kindsEl.setAttribute('aria-label', listName(line.list));
      const nextKindsKey = kindsSig(line.kinds);
      if (nextKindsKey !== this.kindsKey) {
        this.kindsKey = nextKindsKey;
        this.kindItems = line.kinds;
        this.kindsEl.replaceChildren(...this.kindItems.map((item) => el('button', {
          type: 'button',
          class: 'chip live-chip',
          'data-kind': item.kind,
          onclick: () => this.chooseKind(item.kind),
        }, kindLabel(item.kind))));
      }
    } else {
      this.kindItems = [];
      this.kindsKey = '';
      this.kindsEl.replaceChildren();
    }

    let chosenListBtn = null;
    for (const btn of this.listsEl.children) {
      const on = btn.dataset.list === line.list;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
      if (on) chosenListBtn = btn;
    }
    let chosenKindBtn = null;
    for (const btn of this.kindsEl.children) {
      const on = btn.dataset.kind === line.kind;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
      if (on) chosenKindBtn = btn;
    }
    scrollChipIntoView(this.listsEl, chosenListBtn);
    if (chosenKindBtn) scrollChipIntoView(this.kindsEl, chosenKindBtn);
    this.measureTop();
  }

  chooseList(list) {
    rememberList(list, this.profileId);
    this.scroller.scrollTo(0, 0);
    for (const btn of this.listsEl.children) {
      const on = btn.dataset.list === list;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
      if (on) scrollChipIntoView(this.listsEl, btn);
    }
    if (list === MINE) this.kindsEl.hidden = true;
    if (this.line && this.line.list === list && this.line.kind === ALL && this.line.total !== null) {
      this.syncVisible({ force: true });
      return;
    }
    this.scrollDir = 1;
    this.loadLine(list, ALL, { fromPlayer: false, resetScroll: true });
  }

  chooseKind(kind) {
    if (!this.line) return;
    this.scroller.scrollTo(0, 0);
    for (const btn of this.kindsEl.children) {
      const on = btn.dataset.kind === kind;
      btn.classList.toggle('is-current', on);
      btn.setAttribute('aria-pressed', String(on));
      if (on) scrollChipIntoView(this.kindsEl, btn);
    }
    if (this.line.kind === kind && this.line.total !== null) {
      this.syncVisible({ force: true });
      return;
    }
    this.scrollDir = 1;
    this.loadLine(this.line.list, kind, { fromPlayer: false, resetScroll: true });
  }

  acquireRow() {
    if (this.pool.length) return this.pool.pop();
    return livePhoneRow(null, new Date(), {
      deferPic: true,
      onPlay: (ch) => this.playChannel(ch),
      onMenu: (_ch, _btn, main) => openContext(this.view, main),
    });
  }

  bindRow(item, c, now, { deferPic = false, visible = true, keepOld = false } = {}) {
    const main = item._main;
    const prevId = main._channel?.id ?? null;
    if (!c && keepOld && main._channel) {
      if (!deferPic) {
        if (visible) this.pics.keep(main._pic, main._channel);
        else this.pics.drop(main._pic);
      }
      return;
    }
    if (c && prevId === c.id) {
      updateLivePhoneRow(item, c, now);
      if (!deferPic) {
        if (visible) this.pics.keep(main._pic, c);
        else this.pics.drop(main._pic);
      }
    } else {
      if (prevId) this.pics.drop(main._pic);
      bindLivePhoneRow(item, c, now, { deferPic });
      if (c && !deferPic) {
        if (visible) this.pics.keep(main._pic, c);
        else this.pics.drop(main._pic);
      }
    }
    if (c && this.line) {
      attachContext(main, { kind: 'channel', channel: c, line: { list: this.line.list, kind: this.line.kind } });
    } else {
      main.removeAttribute('data-ctx');
    }
  }

  syncPicsWindow(visStart, visEnd, { fast = false } = {}) {
    for (const [idx, item] of this.nodes) {
      const main = item._main;
      if (!main._channel) continue;
      if (idx >= visStart && idx < visEnd) {
        if (!fast) this.pics.keep(main._pic, main._channel);
      } else {
        this.pics.drop(main._pic);
      }
    }
  }

  clearList() {
    for (const item of this.nodes.values()) {
      this.pics.drop(item._main._pic);
      clearPic(item._main._pic);
      item.remove();
      this.pool.push(item);
    }
    this.nodes.clear();
    this.startIdx = -1;
    this.endIdx = -1;
  }

  renderWaiting() {
    this.waitingMode = true;
    this.view.waiting = true;
    this.emptyEl.hidden = true;
    this.listEl.hidden = false;
    this.clearList();
    this.topPad.style.height = '0px';
    this.botPad.style.height = '0px';
    const now = new Date();
    const rows = [];
    for (let i = 0; i < WAITING_TILES; i++) {
      const item = this.acquireRow();
      this.bindRow(item, null, now, { deferPic: true, visible: false });
      this.nodes.set(i, item);
      rows.push(item);
    }
    this.sliceEl.replaceChildren(...rows);
  }

  applyLoaded({ targetIndex = null, fromPlayer = false, snap = null, resetScroll = false, fetched = false, isUpdate = false } = {}) {
    const wasWaiting = this.waitingMode;
    this.waitingMode = false;
    this.view.waiting = false;
    const line = this.line;
    if (!line) return;

    if (isUpdate && !wasWaiting && !fromPlayer && !resetScroll) {
      this.onLineUpdate();
      this.tracker.setChannels(this.visibleChannels(), { fetched });
      return;
    }

    this.renderChips();
    const isEmpty = line.total === 0;
    this.emptyEl.hidden = !isEmpty;
    this.listEl.hidden = isEmpty;
    if (isEmpty) {
      this.clearList();
      this.topPad.style.height = '0px';
      this.botPad.style.height = '0px';
      this.tracker.setChannels([], { fetched });
      return;
    }

    if (resetScroll) {
      this.scroller.scrollTo(0, 0);
    } else if (fromPlayer && targetIndex !== null) {
      const sameLine = snap?.live?.list === line.list && snap?.live?.kind === line.kind;
      const baseScroll = sameLine ? (snap?.live?.scroll ?? snap?.scroll ?? 0) : 0;
      this.scroller.scrollTo(0, baseScroll);
      const rowTop = this.listTop + targetIndex * PHONE_ROW_H;
      const rowBottom = rowTop + PHONE_ROW_H;
      const vh = this.viewportH();
      const inView = rowTop >= baseScroll && rowBottom <= baseScroll + vh;
      if (!inView) {
        const goal = targetIndex <= 0 ? 0 : Math.max(0, this.listTop + (targetIndex - 1) * PHONE_ROW_H);
        this.scroller.scrollTo(0, goal);
      }
    } else if (snap) {
      const prevScroll = snap?.live?.scroll ?? snap?.scroll ?? 0;
      if (prevScroll > 0) this.scroller.scrollTo(0, prevScroll);
    }

    this.clearList();
    this.syncVisible({ force: true, fetched });
  }

  onLineUpdate() {
    if (!this.line || this.line.total === null) return;
    if (this.waitingMode) {
      this.applyLoaded({ fetched: true });
      return;
    }
    syncSavedFromLine(this.line);
    this.renderChips();
    const total = this.line.total;
    this.emptyEl.hidden = total > 0;
    this.listEl.hidden = total === 0;
    if (total === 0) {
      this.clearList();
      this.topPad.style.height = '0px';
      this.botPad.style.height = '0px';
      this.tracker.setChannels([]);
      return;
    }
    const now = new Date();
    const deferPic = Boolean(this.settleTimer);
    const [visStart, visEnd] = this.visibleRange();
    for (const [idx, item] of this.nodes) {
      if (idx < total) this.bindRow(item, this.line.at(idx), now, { deferPic, visible: idx >= visStart && idx < visEnd, keepOld: true });
    }
    this.syncVisible({ force: true, fast: deferPic });
  }

  onScroll() {
    if (this.waitingMode || !this.line || !this.line.total) return;
    const nowMs = Date.now();
    const top = this.scroller.scrollTop || 0;
    if (top !== this.lastScrollTop) this.scrollDir = top > this.lastScrollTop ? 1 : -1;
    const fast = this.lastScrollAt > 0 && (nowMs - this.lastScrollAt) < FAST_MS && Math.abs(top - this.lastScrollTop) > 40;
    this.lastScrollAt = nowMs;
    this.lastScrollTop = top;
    this.syncVisible({ fast });
  }

  visibleRange() {
    if (!this.line || !this.line.total) return [0, 0];
    const total = this.line.total;
    const scrollTop = this.scroller.scrollTop || 0;
    const vh = this.viewportH();
    const relTop = scrollTop - this.listTop;
    const visStart = Math.max(0, Math.floor(relTop / PHONE_ROW_H));
    const visEnd = Math.min(total, Math.ceil((relTop + vh) / PHONE_ROW_H));
    return [visStart, visEnd];
  }

  syncVisible({ force = false, fast = false, fetched = false } = {}) {
    const line = this.line;
    if (this.waitingMode || !line || !line.total) return;
    const total = line.total;
    const vh = this.viewportH();
    const maxScroll = Math.max(0, this.listTop + total * PHONE_ROW_H - vh);
    if ((this.scroller.scrollTop || 0) > maxScroll) this.scroller.scrollTo(0, maxScroll);
    const scrollTop = this.scroller.scrollTop || 0;
    const relTop = scrollTop - this.listTop;
    const visStart = Math.max(0, Math.floor(relTop / PHONE_ROW_H));
    const visEnd = Math.min(total, Math.ceil((relTop + vh) / PHONE_ROW_H));
    const startIdx = Math.max(0, visStart - PHONE_BUF_ROWS);
    const endIdx = Math.min(total, visEnd + PHONE_BUF_ROWS);

    const screenRows = Math.max(1, Math.ceil(vh / PHONE_ROW_H));
    const ahead = screenRows * 2;
    const needFrom = this.scrollDir >= 0 ? startIdx : Math.max(0, visStart - ahead);
    const needTo = this.scrollDir >= 0 ? Math.min(total, visEnd + ahead) : endIdx;
    line.need(needFrom, needTo);

    const visKey = `${line.list}:${line.kind}:${visStart}:${visEnd}`;
    if (!force && startIdx === this.startIdx && endIdx === this.endIdx) {
      if (visKey !== this.lastVisKey) {
        this.syncPicsWindow(visStart, visEnd, { fast });
        this.lastVisKey = visKey;
        this.tracker.setChannels(this.visibleChannels(), { fetched });
      }
      return;
    }
    this.startIdx = startIdx;
    this.endIdx = endIdx;

    this.topPad.style.height = `${startIdx * PHONE_ROW_H}px`;
    this.botPad.style.height = `${Math.max(0, total - endIdx) * PHONE_ROW_H}px`;

    for (const [idx, item] of [...this.nodes]) {
      if (idx < startIdx || idx >= endIdx) {
        this.pics.drop(item._main._pic);
        clearPic(item._main._pic);
        item.remove();
        this.nodes.delete(idx);
        this.pool.push(item);
      }
    }

    const now = new Date();
    let pos = 0;
    for (let i = startIdx; i < endIdx; i++) {
      let item = this.nodes.get(i);
      if (!item) {
        item = this.acquireRow();
        this.bindRow(item, line.at(i), now, { deferPic: fast, visible: i >= visStart && i < visEnd });
        this.nodes.set(i, item);
      }
      const cur = this.sliceEl.children[pos] ?? null;
      if (cur !== item) {
        if (cur) cur.before(item);
        else this.sliceEl.append(item);
      }
      pos += 1;
    }

    this.syncPicsWindow(visStart, visEnd, { fast });

    if (fast) {
      clearTimeout(this.settleTimer);
      this.settleTimer = setTimeout(() => {
        this.settleTimer = null;
        if (!this.destroyed) this.hydrateVisiblePics();
      }, SETTLE_MS);
    }

    if (force || fetched || visKey !== this.lastVisKey) {
      this.lastVisKey = visKey;
      this.tracker.setChannels(this.visibleChannels(), { fetched });
    }
  }

  hydrateVisiblePics() {
    const [visStart, visEnd] = this.visibleRange();
    for (const [idx, item] of this.nodes) {
      const main = item._main;
      if (!main._channel) continue;
      if (idx >= visStart && idx < visEnd) {
        this.pics.keep(main._pic, main._channel);
      } else {
        this.pics.drop(main._pic);
        if (!main._pic.live.id) showLive(main._pic, main._channel);
      }
    }
  }

  tick(now = new Date()) {
    for (const item of this.nodes.values()) {
      if (item._main._channel) updateLivePhoneRow(item, item._main._channel, now);
    }
  }

  snapshot() {
    if (!this.line) return null;
    return {
      list: this.line.list,
      kind: this.line.kind,
      scroll: this.scroller?.scrollTop ?? 0,
    };
  }

  destroy() {
    if (this.onResize) {
      removeEventListener('resize', this.onResize);
      this.onResize = null;
    }
    super.destroy();
  }
}
