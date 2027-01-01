// Live TV player overlays: the cover while a channel is being put on, the bottom bar, and the left channel list.
import { bar, channelLogo, el, icon } from './dom.js';
import { tr } from './language.js';
import { nowNext } from './library.js';
import { kindLabel, listName, livePicture, notePictureGone } from './live-data.js';
import { LivePics, livePic, showLive } from './live-pic.js';
import { CURVE, hasLayout, isFull, isNone } from './motion.js';

const MINUTE_MS = 60000;
const HOLD_PIC_MS = 150; // while a key is held, fetch a new still only after pausing this long
const COVER_FADE_MS = 300;
const COVER_LIGHT_MS = 120;
const NUMBER_AFTER_MS = 800; // number leaves 800 ms after the cover fades away
const WARM_DELAY_MS = 1500; // load neighbour stills 1.5 s after the video moves
const MAX_WARM = 4;
const MAX_LOADED = 64;

const LIST_IDLE_MS = 20000;
const LIST_RENEW_MS = 60000;
const LIST_FAST_MS = 200; // steps closer than this count as holding the key
const MAX_LIST_ROWS = 20;
const LIST_IN_MS = 240;
const LIST_OUT_MS = 150;
const LIST_LIGHT_IN_MS = 160;
const LIST_LIGHT_OUT_MS = 120;
const LIST_ROW_H = { tv: 104, desktop: 72 };
const LIST_HEAD_H = { tv: 80, desktop: 56 };
const TV_HEIGHT = 1080;

const BLANK_CHANNEL = { id: '', name: '', fromService: true, hasPicture: false };
const asPicChannel = (c) => (c.kind === 'radio' ? { ...c, hasPicture: false, now: null, next: null, shows: null } : c);

function clearPic(pic) {
  if (!pic?.live) return;
  pic.live.id = null;
  pic.live.url = null;
  pic.classList.remove('is-no-pic');
  pic.replaceChildren();
}

function clock24(ms) {
  if (!Number.isFinite(ms)) return null;
  const d = new Date(ms < 1e12 ? ms * 1000 : ms);
  if (!Number.isFinite(d.getTime())) return null;
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

function eventSub(c) {
  return [c.about, clock24(c.startsAt)].filter(Boolean).join(' · ');
}

function rowNowText(c, now) {
  if (c.kind === 'events') return eventSub(c);
  return nowNext(c, now)?.now ?? '';
}

// Full-screen still with a 45% shade over it while a channel is being put on, coordinated with the player's BigNumber.
export class LiveCover {
  constructor({ number }) {
    this.number = number;
    this.pic = livePic(BLANK_CHANNEL, { size: 'l' });
    this.shade = el('div', { class: 'live-cover-shade' });
    this.el = el('div', { class: 'live-cover', hidden: true }, this.pic, this.shade);
    this.shown = null;
    this.pending = null;
    this.isRadio = false;
    this.revealed = false;
    this.picTimer = null;
    this.fadeTimer = null;
    this.numberTimer = null;
    this.fadeAnim = null;
    this.warmDelay = null;
    this.warmInterval = null;
    this.warmFn = null;
    this.canWarm = null;
    this.kept = new Map(); // url -> plain img element (at most 4)
    this.loaded = new Set(); // urls whose image bytes arrived
    this.pic.addEventListener('load', (event) => {
      // Read the attribute so relative paths match livePicture() in real browsers (img.src resolves to an absolute URL).
      const src = event.target?.getAttribute?.('src');
      if (src) this.noteLoaded(src);
    }, true);
    this.onVisChange = () => {
      if (!this.warmFn) return;
      if (document.visibilityState === 'hidden') this.clearWarmTimers();
      else if (!this.warmDelay && !this.warmInterval) this.startWarmTimers();
    };
    document.addEventListener('visibilitychange', this.onVisChange);
  }

  noteLoaded(url) {
    if (!url) return;
    this.loaded.delete(url);
    this.loaded.add(url);
    while (this.loaded.size > MAX_LOADED) this.loaded.delete(this.loaded.values().next().value);
  }

  isLoaded(url) {
    if (!url) return false;
    if (this.loaded.has(url)) return true;
    const held = this.kept.get(url);
    return Boolean(held && held.complete && held.naturalWidth > 0);
  }

  clearPic() {
    this.shown = null;
    this.isRadio = false;
    this.el.classList.remove('is-radio');
    clearPic(this.pic);
  }

  show(c, { defer = false, held = false } = {}) {
    const wasIdle = this.el.hidden || this.revealed || this.isRadio;
    clearTimeout(this.picTimer);
    clearTimeout(this.fadeTimer);
    clearTimeout(this.numberTimer);
    this.picTimer = this.fadeTimer = this.numberTimer = null;
    this.fadeAnim?.cancel();
    this.fadeAnim = null;
    this.revealed = false;
    this.pending = null;
    this.el.hidden = false;
    this.number.show(c);
    const url = c.kind === 'radio' ? null : livePicture(c, 'l', MINUTE_MS);
    if (!(defer || held) || !url || this.isLoaded(url)) {
      this.paintPic(c);
      return;
    }
    if (wasIdle) this.clearPic();
    this.pending = c;
    this.picTimer = setTimeout(() => {
      this.picTimer = null;
      this.pending = null;
      this.paintPic(c);
    }, HOLD_PIC_MS);
  }

  paintPic(c) {
    this.shown = c;
    this.isRadio = c.kind === 'radio';
    this.el.classList.toggle('is-radio', this.isRadio);
    showLive(this.pic, asPicChannel(c), MINUTE_MS);
  }

  // Fresh card for the channel already on the cover (e.g. after a cold line lookup).
  update(c) {
    if (!c) return;
    if (this.number.shown?.id === c.id) this.number.show(c);
    if (this.el.hidden) return;
    if (this.pending?.id === c.id) {
      this.pending = c;
      return;
    }
    if (this.shown?.id === c.id) this.paintPic(c);
  }

  // Video started moving: fade out cover, then hide number 800 ms later. Radio keeps the cover up and only drops the number.
  reveal() {
    if (this.revealed) return;
    this.revealed = true;
    if (this.picTimer) {
      clearTimeout(this.picTimer);
      this.picTimer = null;
      if (this.pending) {
        this.paintPic(this.pending);
        this.pending = null;
      }
    }
    clearTimeout(this.fadeTimer);
    clearTimeout(this.numberTimer);
    this.fadeTimer = this.numberTimer = null;
    if (this.isRadio) {
      this.numberTimer = setTimeout(() => {
        this.numberTimer = null;
        this.number.hide();
      }, NUMBER_AFTER_MS);
      return;
    }
    const fadeMs = isNone() ? 0 : isFull() ? COVER_FADE_MS : COVER_LIGHT_MS;
    this.fadeAnim?.cancel();
    this.fadeAnim = null;
    if (fadeMs > 0) {
      this.fadeAnim = this.el.animate([{ opacity: 1 }, { opacity: 0 }], { duration: fadeMs, easing: CURVE, fill: 'forwards' });
      this.fadeTimer = setTimeout(() => {
        this.fadeTimer = null;
        this.el.hidden = true;
        this.fadeAnim?.cancel();
        this.fadeAnim = null;
      }, fadeMs);
    } else {
      this.el.hidden = true;
    }
    this.numberTimer = setTimeout(() => {
      this.numberTimer = null;
      this.number.hide();
    }, fadeMs + NUMBER_AFTER_MS);
  }

  // Channel failed: no picture and no number over the error message on black.
  clear() {
    clearTimeout(this.picTimer);
    clearTimeout(this.fadeTimer);
    clearTimeout(this.numberTimer);
    this.picTimer = this.fadeTimer = this.numberTimer = null;
    this.pending = null;
    this.revealed = false;
    this.isRadio = false;
    this.fadeAnim?.cancel();
    this.fadeAnim = null;
    this.el.hidden = true;
    this.el.classList.remove('is-radio');
    this.number.hide();
    this.stopWarm();
  }

  warm(channels) {
    const activeId = (this.pending ?? this.shown)?.id;
    for (const c of channels) {
      if (!c || c.kind === 'radio' || c.id === activeId) continue;
      const url = livePicture(c, 'l', MINUTE_MS);
      if (!url) continue;
      if (this.kept.has(url)) {
        const existing = this.kept.get(url);
        this.kept.delete(url);
        this.kept.set(url, existing);
        continue;
      }
      const img = el('img', { alt: '', decoding: 'async' });
      img.addEventListener('load', () => this.noteLoaded(url));
      img.addEventListener('error', () => {
        notePictureGone(c);
        this.kept.delete(url);
      });
      img.src = url;
      this.kept.set(url, img);
      while (this.kept.size > MAX_WARM) this.kept.delete(this.kept.keys().next().value);
    }
  }

  mayWarm() {
    return document.visibilityState !== 'hidden' && (!this.canWarm || this.canWarm());
  }

  clearWarmTimers() {
    clearTimeout(this.warmDelay);
    clearInterval(this.warmInterval);
    this.warmDelay = this.warmInterval = null;
  }

  startWarmTimers() {
    this.clearWarmTimers();
    if (!this.warmFn || document.visibilityState === 'hidden') return;
    this.warmDelay = setTimeout(() => {
      this.warmDelay = null;
      if (!this.warmFn || !this.mayWarm()) return;
      this.warm(this.warmFn());
      this.warmInterval = setInterval(() => {
        if (!this.warmFn || !this.mayWarm()) return;
        this.warm(this.warmFn());
      }, MINUTE_MS);
    }, WARM_DELAY_MS);
  }

  scheduleWarm(neighboursFn, { canWarm = null } = {}) {
    this.stopWarm();
    this.warmFn = neighboursFn;
    this.canWarm = canWarm;
    this.startWarmTimers();
  }

  stopWarm() {
    this.warmFn = null;
    this.canWarm = null;
    this.clearWarmTimers();
  }

  destroy() {
    document.removeEventListener('visibilitychange', this.onVisChange);
    this.clear();
    this.kept.clear();
    this.loaded.clear();
  }
}

// Full-width bottom info bar with black-to-transparent gradient and three parts aligned on the bottom baseline.
export class LiveBar {
  constructor({ view, onZap, onList }) {
    this.view = view;
    this.logoKey = null;
    this.logoSlot = el('div', { class: 'live-bar-logo' });
    this.numEl = el('span', { class: 'live-bar-num' });
    this.nameEl = el('h1', { class: 'live-bar-name' });
    this.chRow = el('div', { class: 'live-bar-ch' }, this.numEl, this.nameEl);
    this.kindEl = el('span', { class: 'live-bar-kind', hidden: true });
    this.left = el('div', { class: 'live-bar-left' }, this.logoSlot, this.chRow, this.kindEl);

    this.nowEl = el('p', { class: 'live-bar-now' });
    this.episodeEl = el('p', { class: 'live-bar-episode', hidden: true });
    this.fromEl = el('span', { class: 'live-bar-clock' });
    this.progress = bar(0);
    this.progressFill = this.progress.querySelector('i');
    this.untilEl = el('span', { class: 'live-bar-clock' });
    this.timeRow = el('div', { class: 'live-bar-time' }, this.fromEl, this.progress, this.untilEl);
    this.middle = el('div', { class: 'live-bar-mid' }, this.nowEl, this.episodeEl, this.timeRow);

    this.thenLabel = el('span', { class: 'live-bar-then-label' });
    this.thenShow = el('p', { class: 'live-bar-then-show lines-2' });
    this.right = el('div', { class: 'live-bar-right' }, this.thenLabel, this.thenShow);

    this.actions = view === 'tv' ? null : el('div', { class: 'live-bar-actions' },
      el('button', {
        type: 'button',
        class: 'round',
        'aria-label': tr('live.previous'),
        onclick: (event) => { event.stopPropagation(); onZap(-1); },
      }, icon('down')),
      el('button', {
        type: 'button',
        class: 'round',
        'aria-label': tr('live.nextChannel'),
        onclick: (event) => { event.stopPropagation(); onZap(1); },
      }, icon('up')),
      view === 'desktop' && el('button', {
        type: 'button',
        class: 'btn live-bar-list-btn',
        onclick: (event) => { event.stopPropagation(); onList(); },
      }, tr('live.list')));

    this.el = el('footer', { class: 'live-bar' }, this.left, this.middle, this.right, this.actions);
  }

  paint(c, now = new Date()) {
    if (!c) return null;
    if (c.kind === 'events') {
      this.el.classList.add('is-event');
      this.el.classList.remove('is-no-guide');
      this.logoKey = null;
      this.logoSlot.hidden = true;
      this.logoSlot.replaceChildren();
      this.chRow.hidden = true;
      this.numEl.textContent = '';
      this.nameEl.textContent = '';
      this.kindEl.hidden = false;
      this.kindEl.textContent = kindLabel('events');

      this.middle.hidden = false;
      this.nowEl.textContent = c.name ?? '';
      const sub = eventSub(c);
      this.nowEl.classList.toggle('lines-2', !sub);
      this.episodeEl.hidden = !sub;
      this.episodeEl.textContent = sub;
      this.timeRow.hidden = true;
      this.fromEl.textContent = '';
      this.untilEl.textContent = '';

      this.right.hidden = true;
      this.thenLabel.textContent = '';
      this.thenShow.replaceChildren();
      return null;
    }

    this.el.classList.remove('is-event');
    this.kindEl.hidden = true;
    this.kindEl.textContent = '';
    this.logoSlot.hidden = false;
    this.chRow.hidden = false;

    const nextKey = `${c.id}|${c.fromService ? 1 : 0}|${c.logo ?? ''}|${c.name ?? ''}|${c.mark ?? ''}|${c.color ?? ''}`;
    if (nextKey !== this.logoKey) {
      this.logoKey = nextKey;
      this.logoSlot.replaceChildren(channelLogo(c));
    }
    this.numEl.hidden = c.number == null;
    this.numEl.textContent = c.number != null ? String(c.number) : '';
    this.nameEl.textContent = c.name ?? '';

    const p = nowNext(c, now);
    this.el.classList.toggle('is-no-guide', !p);
    if (!p) {
      this.middle.hidden = true;
      this.nowEl.textContent = '';
      this.episodeEl.hidden = true;
      this.episodeEl.textContent = '';
      this.timeRow.hidden = true;
      this.fromEl.textContent = '';
      this.untilEl.textContent = '';
      this.right.hidden = true;
      this.thenLabel.textContent = '';
      this.thenShow.replaceChildren();
      return null;
    }

    this.middle.hidden = false;
    this.nowEl.textContent = p.now;
    this.nowEl.classList.toggle('lines-2', !p.episode); // the second line is free: a long name may use it
    this.episodeEl.hidden = !p.episode;
    this.episodeEl.textContent = p.episode ?? '';
    this.timeRow.hidden = false;
    this.fromEl.textContent = p.from;
    this.untilEl.textContent = p.until;
    this.progressFill.style.transform = `scaleX(${Math.max(0.02, Math.min(1, p.done))})`;

    if (p.next) {
      this.right.hidden = false;
      this.thenLabel.textContent = tr('live.then');
      this.thenShow.replaceChildren(
        ...(p.nextFrom ? [el('span', { class: 'live-bar-then-time' }, p.nextFrom), ' '] : []),
        p.next,
      );
    } else {
      this.right.hidden = true;
      this.thenLabel.textContent = '';
      this.thenShow.replaceChildren();
    }
    return p;
  }
}

// Virtualized left-side channel list (TV and desktop only). Only the rows on screen plus two exist in the DOM.
export class LiveList {
  constructor({ view, line, currentIndex, currentId = null, onPick, onClose }) {
    this.view = view;
    this.line = line;
    this.currentIndex = Math.max(0, currentIndex);
    this.currentId = currentId ?? line.at(this.currentIndex)?.id ?? null;
    this.onPick = onPick;
    this.onClose = onClose;
    this.rowH = LIST_ROW_H[view] ?? LIST_ROW_H.desktop;
    this.headH = LIST_HEAD_H[view] ?? LIST_HEAD_H.desktop;
    this.at = Math.max(0, Math.min(Math.max(0, (line.total || 1) - 1), this.currentIndex));
    this.isOpen = true;
    this.rows = new Map();
    this.pool = [];
    this.viewFirst = 0;
    this.viewLast = -1;
    this.pics = new LivePics();
    this.lastMoveAt = 0;
    this.settleTimer = null;
    this.idleTimer = null;
    this.renewTimer = null;
    this.leaveTimer = null;

    const title = listName(line.list);
    this.head = el('header', { class: 'live-list-head' }, title);
    this.body = el('div', { class: 'live-list-body', role: 'listbox', 'aria-label': title });
    this.el = el('aside', { class: 'live-list' }, this.head, this.body);
    this.el.addEventListener('click', (event) => event.stopPropagation());
    this.el.addEventListener('wheel', (event) => {
      if (!this.isOpen) return;
      event.preventDefault();
      this.scrollBy(event.deltaY);
    }, { passive: false });

    this.scrollTop = this.centeredScroll(this.at);
    this.unsub = line.on(() => { if (this.isOpen) this.render(); });
    this.render();
    this.animateIn();
    this.resetIdle();
    this.renewTimer = setInterval(() => {
      if (this.isOpen && document.visibilityState !== 'hidden' && this.viewLast >= this.viewFirst) {
        this.line.renew(this.viewFirst, this.viewLast + 1);
      }
    }, LIST_RENEW_MS);
  }

  viewportHeight() {
    if (this.view === 'tv') return TV_HEIGHT - this.headH;
    const h = this.body.clientHeight;
    return h > 200 ? h : Math.max(400, (globalThis.innerHeight || 900) - this.headH);
  }

  centeredScroll(index) {
    const total = this.line.total || 0;
    const vh = this.viewportHeight();
    const max = Math.max(0, total * this.rowH - vh);
    return Math.max(0, Math.min(max, index * this.rowH - (vh - this.rowH) / 2));
  }

  animateIn() {
    if (isNone()) return;
    const frames = isFull()
      ? [{ opacity: 0, transform: 'translate3d(-24px, 0, 0)' }, { opacity: 1, transform: 'none' }]
      : [{ opacity: 0 }, { opacity: 1 }];
    const duration = isFull() ? LIST_IN_MS : LIST_LIGHT_IN_MS;
    this.el.animate(frames, { duration, easing: CURVE });
  }

  resetIdle() {
    clearTimeout(this.idleTimer);
    this.idleTimer = setTimeout(() => this.close(), LIST_IDLE_MS);
  }

  noteMove() {
    const nowMs = Date.now();
    const fast = this.lastMoveAt > 0 && (nowMs - this.lastMoveAt) < LIST_FAST_MS;
    this.lastMoveAt = nowMs;
    return fast;
  }

  step(delta) {
    if (!this.isOpen || !this.line.total) return;
    this.at = this.line.step(this.at, delta);
    this.scrollTop = this.centeredScroll(this.at);
    this.resetIdle();
    this.render({ fast: this.noteMove() });
  }

  scrollBy(deltaY) {
    if (!this.isOpen || !this.line.total) return;
    this.scrollTop += deltaY;
    this.resetIdle();
    this.render({ fast: this.noteMove() });
  }

  choose() {
    if (!this.isOpen) return;
    const picked = this.line.at(this.at);
    if (!picked) {
      if (this.at === this.currentIndex) this.close();
      return;
    }
    const idx = this.at;
    const same = this.currentId ? picked.id === this.currentId : idx === this.currentIndex;
    this.close();
    if (!same) this.onPick(idx, picked);
  }

  makeRow() {
    const pic = el('span', { class: 'live-pic' });
    pic.live = { id: null, url: null, size: 's' };
    const numEl = el('span', { class: 'live-list-num' });
    const nameEl = el('span', { class: 'live-list-name' });
    const nowEl = el('span', { class: 'live-list-now' });
    const blankEl = el('span', { class: 'live-list-blank', hidden: true });
    const textEl = el('span', { class: 'live-list-text' }, nameEl, nowEl, blankEl);
    const rec = { el: null, pic, numEl, nameEl, nowEl, blankEl, index: -1, id: null, isEmpty: true };
    rec.el = el('button', {
      type: 'button',
      class: 'live-list-row is-empty',
      role: 'option',
      tabindex: '-1',
      onclick: (event) => {
        event.stopPropagation();
        if (rec.isEmpty || rec.index < 0) return;
        this.at = rec.index;
        this.choose();
      },
    }, numEl, pic, textEl);
    return rec;
  }

  // Reuses an existing row element for another channel (or an empty slot while a part is still loading).
  bindRow(rec, index, c, now, { deferPic = false } = {}) {
    rec.index = index;
    rec.el.setAttribute('data-index', String(index));
    if (!c) {
      if (rec.id !== null) this.pics.drop(rec.pic);
      rec.id = null;
      rec.isEmpty = true;
      rec.el.classList.add('is-empty');
      delete rec.el.dataset.channel;
      rec.el.removeAttribute('data-channel');
      rec.el.setAttribute('aria-hidden', 'true');
      rec.el.setAttribute('disabled', '');
      clearPic(rec.pic);
      rec.pic.classList.add('is-no-pic');
      rec.numEl.textContent = '';
      rec.nameEl.textContent = '';
      rec.nameEl.hidden = true;
      rec.nowEl.textContent = '';
      rec.nowEl.hidden = true;
      rec.blankEl.hidden = false;
      return;
    }
    const sameId = !rec.isEmpty && rec.id === c.id;
    rec.id = c.id;
    rec.isEmpty = false;
    rec.el.classList.remove('is-empty');
    rec.el.setAttribute('data-channel', c.id);
    rec.el.removeAttribute('aria-hidden');
    rec.el.removeAttribute('disabled');
    rec.nameEl.hidden = false;
    rec.nowEl.hidden = false;
    rec.blankEl.hidden = true;
    const numText = c.number != null ? String(c.number) : '';
    if (rec.numEl.textContent !== numText) rec.numEl.textContent = numText;
    const nameText = c.name ?? '';
    if (rec.nameEl.textContent !== nameText) rec.nameEl.textContent = nameText;
    const nowText = rowNowText(c, now);
    if (rec.nowEl.textContent !== nowText) rec.nowEl.textContent = nowText;

    const picCard = asPicChannel(c);
    if (deferPic) {
      if (!sameId) {
        this.pics.drop(rec.pic);
        clearPic(rec.pic);
      } else if (this.pics.pics.has(rec.pic)) {
        this.pics.pics.set(rec.pic, picCard);
      }
      return;
    }
    if (!sameId) this.pics.drop(rec.pic);
    this.pics.keep(rec.pic, picCard);
  }

  hydratePics() {
    if (!this.isOpen) return;
    this.pics.isAsleep = false;
    for (const [idx, rec] of this.rows) {
      if (rec.isEmpty) continue;
      const c = this.line.at(idx);
      if (c) this.pics.keep(rec.pic, asPicChannel(c));
    }
    this.pics.stand(this.rows.get(this.at)?.pic ?? null);
  }

  render({ fast = false } = {}) {
    const total = this.line.total || 0;
    if (!total) return;
    if (this.at >= total) this.at = total - 1;
    const vh = this.viewportHeight();
    const maxScroll = Math.max(0, total * this.rowH - vh);
    this.scrollTop = Math.max(0, Math.min(maxScroll, this.scrollTop));

    const onScreen = Math.ceil(vh / this.rowH);
    const count = Math.min(total, Math.min(onScreen + 2, MAX_LIST_ROWS));
    const firstVisible = Math.floor(this.scrollTop / this.rowH);
    let first = Math.max(0, firstVisible - 1);
    if (onScreen + 2 > MAX_LIST_ROWS) first = Math.max(0, Math.floor(firstVisible + (onScreen - count) / 2));
    first = Math.max(0, Math.min(total - count, first));
    const last = first + count - 1;
    this.viewFirst = first;
    this.viewLast = last;

    const deferPic = fast || Boolean(this.settleTimer);
    // Keep rows that leave the viewport so we can give them a new channel instead of rebuilding DOM nodes.
    const reusable = [];
    for (const [idx, rec] of [...this.rows]) {
      if (idx < first || idx > last) {
        this.pics.drop(rec.pic);
        this.rows.delete(idx);
        reusable.push(rec);
      }
    }

    const now = new Date();
    for (let i = first; i <= last; i++) {
      const c = this.line.at(i);
      let rec = this.rows.get(i);
      if (!rec) {
        rec = reusable.pop() ?? this.pool.pop() ?? this.makeRow();
        this.rows.set(i, rec);
        if (!rec.el.parentNode) this.body.append(rec.el);
      }
      this.bindRow(rec, i, c, now, { deferPic });
      const isFocus = i === this.at;
      const isCurrent = c && this.currentId ? c.id === this.currentId : i === this.currentIndex;
      rec.el.classList.toggle('is-focus', isFocus);
      rec.el.classList.toggle('is-current', isCurrent);
      rec.el.setAttribute('aria-selected', String(isFocus));
      rec.el.style.transform = `translate3d(0, ${Math.round(i * this.rowH - this.scrollTop)}px, 0)`;
    }

    for (const extra of reusable) {
      clearPic(extra.pic);
      extra.id = null;
      extra.index = -1;
      extra.isEmpty = true;
      extra.el.remove();
      if (this.rows.size + this.pool.length < MAX_LIST_ROWS) this.pool.push(extra);
    }

    if (fast) {
      this.pics.isAsleep = true;
      clearTimeout(this.settleTimer);
      this.settleTimer = setTimeout(() => {
        this.settleTimer = null;
        this.hydratePics();
      }, HOLD_PIC_MS);
    }

    this.pics.stand(deferPic ? null : (this.rows.get(this.at)?.pic ?? null));
    this.line.need(first, last + 1);
  }

  close({ silent = false } = {}) {
    if (!this.isOpen) return;
    this.isOpen = false;
    clearTimeout(this.idleTimer);
    clearInterval(this.renewTimer);
    clearTimeout(this.settleTimer);
    this.idleTimer = this.renewTimer = this.settleTimer = null;
    this.unsub?.();
    this.unsub = null;
    this.pics.stop();
    this.rows.clear();
    this.pool.length = 0;

    const outMs = isNone() ? 0 : isFull() ? LIST_OUT_MS : LIST_LIGHT_OUT_MS;
    if (!silent && outMs > 0 && hasLayout(this.el)) {
      this.el.classList.add('is-leaving');
      this.el.setAttribute('aria-hidden', 'true');
      const frames = isFull()
        ? [{ opacity: 1, transform: 'none' }, { opacity: 0, transform: 'translate3d(-24px, 0, 0)' }]
        : [{ opacity: 1 }, { opacity: 0 }];
      this.el.animate(frames, { duration: outMs, easing: CURVE, fill: 'forwards' });
      const node = this.el;
      this.leaveTimer = setTimeout(() => { this.leaveTimer = null; node.remove(); }, outMs);
    } else {
      clearTimeout(this.leaveTimer);
      this.leaveTimer = null;
      this.el.remove();
    }
    if (!silent) this.onClose?.();
  }

  destroy() {
    clearTimeout(this.leaveTimer);
    this.leaveTimer = null;
    this.close({ silent: true });
    this.el.remove();
  }
}
