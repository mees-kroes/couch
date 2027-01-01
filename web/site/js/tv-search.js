// TV search page: pure black, left field + words, right 3-column card wall always in view above the OS keyboard.
import { attachContext } from './context.js';
import { diary } from './diary.js';
import { card, el, icon } from './dom.js';
import { ScreenFocus, SearchFocus } from './focus.js';
import { spoken, tr } from './language.js';
import {
  SEARCH_POLL_MS,
  find,
  genreName,
  genreTiles,
  lookFor,
  mergeSearchChannels,
  mergeSearchRows,
  mergeSearchWords,
  popularRow,
  searchCacheKey,
  wordKind,
} from './library.js';
import { searchChannels, splitChannels } from './live.js';
import { showLive } from './live-pic.js';
import { liveTile } from './live-view.js';
import { source } from './source.js';
import { store } from './store.js';
import { createTvField } from './tv-field.js';
import { canListen, listen, stopListening, wasRefused } from './voice.js';

const SEARCH_DEBOUNCE_MS = 200;
const VOICE_PARTIAL_MS = 500;
const FIELD_H = 60;
const WORDS_TOP = 80; // 60px field line + 20px margin
const WORD_H = 60;
const WALL_COLS = 3;
const CARD_H = 171;
const CHANNEL_CARD_H = 257; // 171px face + 14px margin + 36px title + 36px programme
const CARD_GAP = 28;
const LINE_STRIDE = CARD_H + CARD_GAP; // 199px
const CHANNEL_STRIDE = CHANNEL_CARD_H + CARD_GAP; // 285px
const MAX_SEARCH_CHANNELS = 12;
const HEAD_H = 76; // 56px heading + 20px margin
const SECTION_GAP = 44;
const WALL_VIEW_H = 992; // 1080 - 44 top - 44 bottom safe margin

const imgsOf = (els) => els.map((node) => [...node.querySelectorAll('img')].filter((img) => img.dataset.src));

function genreWords(genres) {
  return (Array.isArray(genres) ? genres : []).slice(0, 6).map((g) => ({
    id: `genre-${String(g.genre).toLowerCase()}`,
    genre: String(g.genre).toLowerCase(),
    name: null,
    label: genreName(g.genre),
  }));
}

export class TvSearch {
  constructor(tv, snap) {
    this.tv = tv;
    this.alive = true;
    this.seq = 0;
    this.searchTimer = null;
    this.pollTimer = null;
    this.voiceTimer = null;
    this.abortCtrl = null;
    this.inFlightKey = null;
    this.lastCompletedKey = null;

    this.hasVoice = canListen();
    this.fieldCol = this.hasVoice ? 1 : 0;
    this.voiceState = 'idle';
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    this.voiceHeardAny = false;
    this.voicePrevQuery = '';
    this.voiceLastSearchAt = 0;

    if (snap) {
      store.query = snap.query ?? '';
      store.genre = snap.genre ?? null;
      this.activeWord = snap.search?.word ?? null;
      this.beforeWord = snap.search?.beforeWord ?? null;
    } else {
      this.activeWord = null;
      this.beforeWord = null;
      if (store.genre) {
        this.activeWord = {
          id: `genre-${String(store.genre).toLowerCase()}`,
          genre: String(store.genre).toLowerCase(),
          name: null,
          label: genreName(store.genre),
        };
        store.genre = null;
      }
    }

    this.browseData = source.isDemo
      ? { popular: popularRow(), genres: genreTiles() }
      : source.cachedSearch(store.profileId);

    this.displayRows = [];
    this.displayChannels = [];
    this.displayWords = [];
    this.currentKey = 'browse';
    this.wallSections = [];
    this.wallLines = [];
    this.wordEls = [];

    this.buildDom();
    this.searchFocus = new SearchFocus({
      left: this.buildLeftRows(),
      wall: [],
      viewH: WALL_VIEW_H,
      startRow: 0,
      startCol: this.fieldCol,
    });
    tv.focus = new ScreenFocus(this.searchFocus, tv.railFor({ direct: false }));

    const restoredFromMem = snap ? this.tryRestoreMemory(snap) : false;
    if (!restoredFromMem) {
      this.runSearch({ immediate: true, restoreSnap: snap?.focus ?? null });
    }
    if (this.hasVoice && !snap && !wasRefused()) this.startVoice();
    this.paint({ now: true });
    if (!this.hasVoice && !snap) this.field.open();
  }

  buildDom() {
    const { tv } = this;
    tv.el.classList.add('is-search');

    this.voiceBtn = this.hasVoice ? el('button', {
      type: 'button',
      class: 'btn voice-btn',
      tabindex: '-1',
      'aria-label': tr('search.voice'),
      onclick: () => this.toggleVoice(),
    }, icon('mic')) : null;
    if (this.voiceBtn) this.wireLeft(this.voiceBtn, 0, 0);

    this.field = createTvField({
      inputClassName: 'search-input',
      boxAttrs: { 'aria-label': tr('menu.search') },
      attrs: {
        placeholder: tr('menu.search'),
        'aria-label': tr('menu.search'),
        maxlength: 100,
        autocomplete: 'off',
        autocorrect: 'off',
        spellcheck: 'false',
        enterkeyhint: 'search',
      },
      onOpen: () => {
        if (this.voiceState !== 'idle') this.stopVoice();
        this.voiceLandPending = false;
        this.doneLandPending = false;
        this.wordLandPending = false;
      },
      onText: (text) => this.onFieldText(text),
      onDone: () => this.onFieldDone(),
      onClosed: () => this.paint(),
    });
    this.wireLeft(this.field.box, 0, this.fieldCol);

    const head = el('div', { class: 'query-line' }, this.voiceBtn, this.field.box);
    this.wordsEl = el('div', { class: 'search-words' });
    this.menuEl = el('section', { class: 'search-menu' }, head, this.wordsEl);

    this.wallEl = el('div', { class: 'search-wall' });
    this.windowEl = el('div', { class: 'search-window' }, this.wallEl);

    tv.el.append(this.menuEl, this.windowEl, tv.rail());
  }

  wireLeft(node, row, col) {
    node.addEventListener('click', () => {
      if (!this.alive || this.tv.ask || this.tv.loading || this.tv.player) return;
      if (node !== this.field?.box && this.field?.isOpen) this.field.close({ refocus: false });
      this.tv.focus.open = false;
      this.searchFocus.gotoLeft(row, col);
      this.paint();
    }, true);
  }

  wireWall(node, getPos) {
    node.addEventListener('click', () => {
      if (!this.alive || this.tv.ask || this.tv.loading || this.tv.player) return;
      const pos = getPos();
      if (!pos) return;
      if (this.field?.isOpen) this.field.close({ refocus: false });
      this.tv.focus.open = false;
      this.searchFocus.gotoWall(pos.row, pos.col);
      this.paint();
    }, true);
  }

  buildLeftRows() {
    const rows = [
      this.voiceBtn
        ? { id: 'head', length: 2, els: [this.voiceBtn, this.field.box], x: (c) => (c === 0 ? 30 : 354), y: FIELD_H / 2 }
        : { id: 'head', length: 1, els: [this.field.box], x: () => 317, y: FIELD_H / 2 },
    ];
    this.wordEls.forEach((btn, k) => {
      rows.push({
        id: `word-${k}`,
        length: 1,
        els: [btn],
        x: () => 317,
        y: WORDS_TOP + k * WORD_H + WORD_H / 2,
      });
    });
    return rows;
  }

  activeQueryKey() {
    if (this.activeWord) return searchCacheKey({ word: this.activeWord });
    const text = lookFor(store.query);
    if (text) return searchCacheKey({ q: text });
    return 'browse';
  }

  tryRestoreMemory(snap) {
    const key = this.activeQueryKey();
    if (key === 'browse') {
      if (!this.browseData) return false;
      this.currentKey = 'browse';
      this.applyResults({
        rows: this.browseData.popular?.items?.length ? [this.browseData.popular] : [],
        channels: [],
        words: genreWords(this.browseData.genres),
        sameQuestion: false,
        headingText: '',
        isBrowse: true,
      });
      if (snap?.focus) this.searchFocus.restore(snap.focus);
      if (!source.isDemo) this.renewBrowse();
      return true;
    }
    const cached = source.cachedSearchResult(store.profileId, key);
    if (!cached) return false;
    this.currentKey = key;
    this.lastCompletedKey = cached.isComplete !== false ? key : null;
    this.applyResults({
      rows: cached.rows ?? [],
      channels: cached.channels ?? [],
      words: cached.words ?? [],
      sameQuestion: false,
      headingText: this.activeWord ? this.activeWord.label : lookFor(store.query),
      isBrowse: false,
    });
    if (snap?.focus) this.searchFocus.restore(snap.focus);
    if (!source.isDemo) {
      this.runSearch({ immediate: true, quiet: true, mergeOnly: true, skipDiary: true });
    }
    return true;
  }

  // Input actions -----------------------------------------------------------

  onFieldText(text) {
    if (!this.alive) return;
    if (this.voiceState !== 'idle') this.stopVoice();
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    this.activeWord = null;
    this.beforeWord = null;
    store.query = String(text ?? '').slice(0, 100);
    store.genre = null;
    this.runSearch();
    this.paint();
  }

  onFieldDone() {
    if (!this.alive) return;
    const key = this.activeQueryKey();
    if (key === 'browse' || source.isDemo) {
      this.landAfterDone();
      return;
    }
    if (this.searchTimer) {
      this.doneLandPending = true;
      this.runSearch({ immediate: true });
      return;
    }
    if (this.currentKey === key && !this.abortCtrl) {
      if (this.wallLines.length > 0) {
        this.landAfterDone();
        return;
      }
      if (this.pollTimer) {
        this.doneLandPending = true;
        this.paint();
        return;
      }
      this.landAfterDone();
      return;
    }
    this.doneLandPending = true;
    if (this.inFlightKey === key && this.abortCtrl) {
      this.paint();
      return;
    }
    this.runSearch({ immediate: true });
  }

  insertChar(ch) {
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    if (this.activeWord) {
      this.activeWord = null;
      this.beforeWord = null;
      store.query = ch;
    } else {
      store.query = (store.query + ch).slice(0, 100);
    }
    store.genre = null;
    this.runSearch();
    this.paint();
  }

  insertSpace() {
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    if (this.activeWord) {
      this.activeWord = null;
      this.beforeWord = null;
      store.query = '';
    } else if (store.query) {
      store.query = `${store.query} `.slice(0, 100);
    } else {
      return;
    }
    store.genre = null;
    this.runSearch();
    this.paint();
  }

  deleteOne() {
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    if (this.activeWord) {
      this.activeWord = null;
      this.beforeWord = null;
      store.query = '';
    } else if (store.query) {
      store.query = store.query.slice(0, -1);
    } else {
      return;
    }
    store.genre = null;
    this.runSearch();
    this.paint();
  }

  pickWord(word) {
    if (!word) return;
    if (this.field?.isOpen) this.field.close({ refocus: false });
    this.voiceLandPending = false;
    this.doneLandPending = false;
    if (!this.activeWord) {
      this.beforeWord = {
        query: store.query,
        leftRow: this.searchFocus.leftRow,
        leftCol: this.searchFocus.leftCol,
      };
      const prevKey = this.activeQueryKey();
      if (prevKey !== 'browse') {
        source.rememberSearchResult?.(store.profileId, prevKey, {
          rows: this.displayRows,
          channels: this.displayChannels,
          words: this.displayWords,
          isComplete: this.lastCompletedKey === prevKey,
        });
      }
    }
    diary.step('search.word', 'search', wordKind(word.id));
    this.activeWord = word;
    store.genre = null;
    this.wordLandPending = true;
    this.runSearch({ immediate: true });
    this.paint();
  }

  // Search fetching, polling & merging --------------------------------------

  cancelPending() {
    clearTimeout(this.searchTimer);
    this.searchTimer = null;
    clearTimeout(this.pollTimer);
    this.pollTimer = null;
    this.abortCtrl?.abort();
    this.abortCtrl = null;
    this.inFlightKey = null;
  }

  runSearch({ immediate = false, fromVoicePartial = false, quiet = false, mergeOnly = false, skipDiary = false, restoreSnap = null } = {}) {
    this.cancelPending();
    this.paintQueryLine();

    const text = lookFor(store.query);
    const word = this.activeWord;
    const key = this.activeQueryKey();

    if (key === 'browse') {
      this.currentKey = 'browse';
      this.lastCompletedKey = null;
      this.wordLandPending = false;
      this.applyResults({
        rows: this.browseData?.popular?.items?.length ? [this.browseData.popular] : [],
        channels: [],
        words: genreWords(this.browseData?.genres),
        sameQuestion: false,
        headingText: '',
        isBrowse: true,
      });
      if (restoreSnap) this.searchFocus.restore(restoreSnap);
      if (!source.isDemo) this.renewBrowse();
      return;
    }

    if (source.isDemo) {
      if (!word && text && !fromVoicePartial && !skipDiary) diary.searchCount(text);
      const data = find(word ? { word: word.id } : { q: text }) ?? { rows: [], words: [], isComplete: true };
      const channels = !word && text && source.can('liveTv') ? searchChannels(text, new Date()).slice(0, MAX_SEARCH_CHANNELS) : [];
      this.currentKey = key;
      this.lastCompletedKey = key;
      source.rememberSearchResult?.(store.profileId, key, {
        rows: data.rows ?? [],
        channels,
        words: data.words ?? [],
        isComplete: true,
      });
      this.applyResults({
        rows: data.rows ?? [],
        channels,
        words: data.words ?? [],
        sameQuestion: mergeOnly && this.currentKey === key,
        headingText: word ? word.label : text,
        isBrowse: false,
      });
      if (restoreSnap) this.searchFocus.restore(restoreSnap);
      if (this.wordLandPending) this.landAfterWord();
      return;
    }

    const seq = ++this.seq;
    const hasFind = source.can('find');
    const opts = word
      ? (hasFind ? { word: word.id, quick: true } : (word.genre ? { genre: word.genre } : { q: word.label }))
      : (hasFind ? { q: text, quick: true } : { q: text });
    const headingText = word ? word.label : text;
    let cachedChannels = mergeOnly ? [...this.displayChannels] : null;
    let loggedDiary = skipDiary || fromVoicePartial || Boolean(word);

    const fetchTurn = async (pollIndex, { isPoll = false } = {}) => {
      if (!this.alive || seq !== this.seq) return;
      this.searchTimer = null;
      this.pollTimer = null;
      if (!loggedDiary && text) {
        loggedDiary = true;
        diary.searchCount(text);
      }
      this.abortCtrl?.abort();
      const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
      this.abortCtrl = ctrl;
      this.inFlightKey = key;
      const signal = ctrl?.signal;
      const wantLive = !word && Boolean(text) && source.can('liveTv') && !isPoll;
      const [res, liveRes] = await Promise.all([
        source.search(store.profileId, opts, { signal, quiet: quiet || isPoll }),
        wantLive ? source.live(store.profileId, { q: text }, { signal }) : null,
      ]);
      if (this.abortCtrl === ctrl) {
        this.abortCtrl = null;
        this.inFlightKey = null;
      }
      if (!this.alive || seq !== this.seq || res.aborted || !res.ok) return;

      const sameQuestion = (isPoll || mergeOnly) && this.currentKey === key;
      const incomingRows = res.data.rows ?? [];
      const incomingWords = res.data.words ?? [];
      const incomingChannels = wantLive
        ? (liveRes?.ok ? (liveRes.data.channels ?? []) : [])
        : (sameQuestion ? this.displayChannels : (cachedChannels ?? []));
      if (wantLive) cachedChannels = incomingChannels;

      const nextRows = sameQuestion ? mergeSearchRows(this.displayRows, incomingRows) : incomingRows;
      const nextWords = sameQuestion ? mergeSearchWords(this.displayWords, incomingWords) : incomingWords;
      const nextChannels = (sameQuestion ? mergeSearchChannels(this.displayChannels, incomingChannels) : incomingChannels).slice(0, MAX_SEARCH_CHANNELS);

      this.currentKey = key;
      const complete = hasFind ? res.data.isComplete !== false : true;
      this.lastCompletedKey = complete ? key : null;

      source.rememberSearchResult?.(store.profileId, key, {
        rows: nextRows,
        channels: nextChannels,
        words: nextWords,
        isComplete: complete,
      });

      this.applyResults({
        rows: nextRows,
        channels: nextChannels,
        words: nextWords,
        sameQuestion,
        headingText,
        isBrowse: false,
      });

      if (restoreSnap && !isPoll) {
        this.searchFocus.restore(restoreSnap);
      }

      if (this.voiceLandPending) {
        this.landAfterVoice();
      } else if (this.doneLandPending) {
        if (this.wallLines.length > 0 || complete || !hasFind || pollIndex >= SEARCH_POLL_MS.length) {
          this.landAfterDone();
        } else {
          this.paint();
        }
      } else if (this.wordLandPending) {
        this.landAfterWord();
      } else {
        this.paint();
      }

      if (hasFind && !complete && pollIndex < SEARCH_POLL_MS.length) {
        this.pollTimer = setTimeout(() => fetchTurn(pollIndex + 1, { isPoll: true }), SEARCH_POLL_MS[pollIndex]);
      }
    };

    if (hasFind || immediate || word) {
      fetchTurn(0);
    } else {
      this.searchTimer = setTimeout(() => fetchTurn(0), SEARCH_DEBOUNCE_MS);
    }
  }

  async renewBrowse() {
    const res = await source.search(store.profileId, {}, { quiet: true });
    if (!this.alive || !res.ok) return;
    const prevKey = `${this.browseData?.popular?.items?.map((t) => t.id).join(',')}|${this.browseData?.genres?.map((g) => g.genre).join(',')}`;
    const nextKey = `${res.data.popular?.items?.map((t) => t.id).join(',')}|${res.data.genres?.map((g) => g.genre).join(',')}`;
    this.browseData = res.data;
    if (this.activeQueryKey() !== 'browse' || prevKey === nextKey) return;
    const sameQuestion = this.currentKey === 'browse' && this.displayRows.length > 0;
    const nextRows = res.data.popular?.items?.length ? [res.data.popular] : [];
    const nextWords = genreWords(res.data.genres);
    this.applyResults({
      rows: sameQuestion ? mergeSearchRows(this.displayRows, nextRows, { maxRows: 1 }) : nextRows,
      channels: [],
      words: sameQuestion ? mergeSearchWords(this.displayWords, nextWords) : nextWords,
      sameQuestion,
      headingText: '',
      isBrowse: true,
    });
    this.paint();
  }

  // Rendering ---------------------------------------------------------------

  renderWords(words) {
    const list = (Array.isArray(words) ? words : []).slice(0, 6);
    const same = list.length === this.displayWords.length
      && list.every((w, i) => w.id === this.displayWords[i].id && w.label === this.displayWords[i].label);
    if (same) return;

    const wordRowOffset = 1;
    const canAppend = this.displayWords.length > 0
      && list.length >= this.displayWords.length
      && this.displayWords.every((w, i) => list[i].id === w.id && list[i].label === w.label);

    if (canAppend) {
      for (let k = this.displayWords.length; k < list.length; k++) {
        const w = list[k];
        const btn = el('button', {
          type: 'button',
          class: 'btn btn-text search-word',
          tabindex: '-1',
          'data-word-id': w.id,
          onclick: () => this.pickWord(w),
        }, w.label);
        this.wireLeft(btn, wordRowOffset + k, 0);
        this.wordEls.push(btn);
        this.wordsEl.append(btn);
      }
    } else {
      this.wordEls = list.map((w, k) => {
        const btn = el('button', {
          type: 'button',
          class: 'btn btn-text search-word',
          tabindex: '-1',
          'data-word-id': w.id,
          onclick: () => this.pickWord(w),
        }, w.label);
        this.wireLeft(btn, wordRowOffset + k, 0);
        return btn;
      });
      this.wordsEl.replaceChildren(...this.wordEls);
    }

    this.displayWords = list;
    this.searchFocus.setLeft(this.buildLeftRows());
  }

  rowHeading(row, headingText, isBrowse) {
    if (isBrowse) return row.name || tr('row.popular');
    if (row.key === 'search_results' && headingText) return tr('search.resultsFor', { text: headingText });
    return row.name || (headingText ? tr('search.resultsFor', { text: headingText }) : tr('search.results'));
  }

  makeTitleCard(t, index) {
    const node = card(t, {
      lazy: false,
      tabindex: '-1',
      onclick: () => this.tv.app.go({ name: 'title', id: t.id }),
    });
    attachContext(node, { kind: 'title', title: t, rowId: 'search', at: index, removable: false });
    this.wireWall(node, () => this.findCardPos(node));
    return node;
  }

  makeChannelCard(ch, now) {
    const node = liveTile(ch, now, {
      deferPic: true,
      tabindex: '-1',
      onclick: () => this.tv.app.go({ name: 'play', channel: ch.id }),
    });
    attachContext(node, { kind: 'channel', channel: ch });
    this.wireWall(node, () => this.findCardPos(node));
    return node;
  }

  findCardPos(node) {
    for (let r = 0; r < this.wallLines.length; r++) {
      const c = this.wallLines[r].els.indexOf(node);
      if (c >= 0) return { row: r, col: c };
    }
    return null;
  }

  canPatchSections(nextSpecs) {
    if (!this.wallSections.length || nextSpecs.length < this.wallSections.length) return false;
    for (let i = 0; i < this.wallSections.length; i++) {
      const prev = this.wallSections[i];
      const next = nextSpecs[i];
      if (prev.id !== next.id || prev.kind !== next.kind) return false;
      if (next.items.length < prev.items.length) return false;
      for (let j = 0; j < prev.items.length; j++) {
        if (next.items[j].id !== prev.items[j].id) return false;
      }
    }
    return true;
  }

  appendCardsToSection(sec, newItems, now) {
    const start = sec.cardEls.length;
    newItems.forEach((item, offset) => {
      const idx = start + offset;
      const node = sec.kind === 'channels'
        ? this.makeChannelCard(item, now)
        : this.makeTitleCard(item, idx);
      sec.cardEls.push(node);
      let lineEl = sec.lineEls[sec.lineEls.length - 1];
      if (!lineEl || lineEl.children.length >= WALL_COLS) {
        lineEl = el('div', { class: 'search-line' });
        sec.lineEls.push(lineEl);
        sec.sectionEl.append(lineEl);
      }
      lineEl.append(node);
    });
    sec.items = [...sec.items, ...newItems];
  }

  createSection(spec, now) {
    const sectionEl = el('section', { class: 'row', 'data-row': spec.id }, el('h2', {}, spec.name));
    const sec = {
      id: spec.id,
      kind: spec.kind,
      name: spec.name,
      sectionEl,
      lineEls: [],
      cardEls: [],
      items: [],
    };
    this.appendCardsToSection(sec, spec.items, now);
    return sec;
  }

  rebuildWallLines() {
    const lines = [];
    let cursorY = 0;
    for (const sec of this.wallSections) {
      const count = sec.lineEls.length;
      const itemH = sec.kind === 'channels' ? CHANNEL_CARD_H : CARD_H;
      const stride = itemH + CARD_GAP;
      for (let li = 0; li < count; li++) {
        const els = sec.cardEls.slice(li * WALL_COLS, (li + 1) * WALL_COLS);
        const top = cursorY + HEAD_H + li * stride;
        lines.push({
          id: `${sec.id}-${li}`,
          kind: sec.kind,
          length: els.length,
          els,
          imgs: imgsOf(els),
          hasLoaded: false,
          top,
          headTop: li === 0 ? cursorY : top,
          bottom: top + itemH,
        });
      }
      if (count > 0) {
        cursorY += HEAD_H + count * itemH + (count - 1) * CARD_GAP + SECTION_GAP;
      }
    }
    this.wallLines = lines;
    return lines;
  }

  applyResults({ rows, channels, words, sameQuestion, headingText, isBrowse }) {
    this.renderWords(words);

    const cleanRows = (Array.isArray(rows) ? rows : []).filter((r) => r?.items?.length);
    const cleanChannels = (Array.isArray(channels) ? channels : []).slice(0, MAX_SEARCH_CHANNELS);
    this.displayRows = cleanRows;
    this.displayChannels = cleanChannels;

    const specs = cleanRows.map((r) => ({
      id: r.id || 'results',
      kind: 'titles',
      name: this.rowHeading(r, headingText, isBrowse),
      items: r.items,
    }));
    const { named, others } = splitChannels(cleanChannels, headingText);
    if (named.length) specs.unshift({ id: 'channels-named', kind: 'channels', name: tr('menu.live'), items: named });
    if (others.length) specs.push({ id: 'channels', kind: 'channels', name: tr('search.onTvNow'), items: others });

    const now = new Date();
    if (!specs.length) {
      this.wallSections = [];
      this.wallLines = [];
      this.wallEl.replaceChildren(
        isBrowse
          ? el('section', { class: 'row' })
          : el('section', { class: 'row' }, el('h2', {}, tr('search.nothing', { text: headingText }))),
      );
      this.searchFocus.setWall([], { resetScroll: true });
      return;
    }

    if (sameQuestion && this.canPatchSections(specs)) {
      for (let i = 0; i < this.wallSections.length; i++) {
        const sec = this.wallSections[i];
        const next = specs[i];
        if (next.items.length > sec.items.length) {
          this.appendCardsToSection(sec, next.items.slice(sec.items.length), now);
        }
      }
      for (let i = this.wallSections.length; i < specs.length; i++) {
        const sec = this.createSection(specs[i], now);
        this.wallSections.push(sec);
        this.wallEl.append(sec.sectionEl);
      }
      this.searchFocus.setWall(this.rebuildWallLines(), { resetScroll: false });
      return;
    }

    this.wallSections = specs.map((spec) => this.createSection(spec, now));
    this.wallEl.replaceChildren(...this.wallSections.map((s) => s.sectionEl));
    this.searchFocus.setWall(this.rebuildWallLines(), { resetScroll: !sameQuestion && this.searchFocus.side === 'left' });
  }

  // Painting & lazy image window --------------------------------------------

  paintQueryLine() {
    if (!this.field) return;
    const waitingVoice = this.voiceState !== 'idle' && !this.voiceHeardAny;
    const placeholder = waitingVoice ? tr('search.say') : tr('menu.search');
    if (this.field.input.getAttribute('placeholder') !== placeholder) {
      this.field.input.setAttribute('placeholder', placeholder);
    }
    const wanted = waitingVoice ? '' : (this.activeWord ? this.activeWord.label : store.query);
    if (this.field.value !== wanted) this.field.value = wanted;
    this.field.box.classList.toggle('is-empty', !wanted);
  }

  paintVoiceBtn() {
    if (!this.voiceBtn) return;
    const open = this.voiceState === 'listening';
    this.voiceBtn.classList.toggle('is-listening', open);
    const hasFilled = Boolean(this.voiceBtn.querySelector('.icon-mic-on'));
    if (open !== hasFilled) this.voiceBtn.replaceChildren(icon(open ? 'micOn' : 'mic'));
  }

  loadWallImages() {
    const y = this.searchFocus.wallY;
    const minY = y - LINE_STRIDE;
    const maxY = y + WALL_VIEW_H + LINE_STRIDE;
    const chMinY = y - CHANNEL_STRIDE;
    const chMaxY = y + WALL_VIEW_H + CHANNEL_STRIDE;
    for (const line of this.wallLines) {
      if (line.kind === 'channels') {
        if (line.bottom < chMinY || line.top > chMaxY) continue;
        if (!line.hasLoaded) {
          for (const node of line.els) {
            if (node._pic && node._channel && !node._pic.live.id) showLive(node._pic, node._channel);
          }
          line.hasLoaded = true;
        }
        continue;
      }
      if (!line.imgs?.length) continue;
      if (line.bottom < minY - LINE_STRIDE || line.top > maxY + LINE_STRIDE) {
        if (!line.hasLoaded) continue;
        for (const group of line.imgs) {
          for (const img of group) {
            if (img.hasAttribute('src')) {
              img.classList.remove('is-loaded');
              img.removeAttribute('src');
            }
          }
        }
        line.hasLoaded = false;
        continue;
      }
      if (line.bottom < minY || line.top > maxY) continue;
      for (const group of line.imgs) {
        for (const img of group) {
          if (!img.hasAttribute('src') && img.dataset.src) {
            img.src = img.dataset.src;
            if (img.complete && img.naturalWidth > 0) img.classList.add('is-loaded');
          }
        }
      }
      line.hasLoaded = true;
    }
  }

  paint({ now = false } = {}) {
    if (!this.alive || !this.tv.focus) return;
    const { open, at } = this.tv.focus;
    this.tv.railOpen = open;
    this.tv.railEl?.classList.toggle('is-open', open);
    this.paintQueryLine();

    const zone = this.searchFocus.zone;
    const col = this.searchFocus.col;
    const targetEl = open ? this.tv.railEls[at] : (zone?.els?.[col] ?? null);
    this.tv.mark(targetEl);

    const y = this.searchFocus.wallY;
    this.wallEl.style.transform = y ? `translate3d(0,${-y}px,0)` : 'translate3d(0,0,0)';
    this.loadWallImages();
    if (now && targetEl && document.activeElement !== targetEl && !(this.field?.isOpen && targetEl === this.field.box)) {
      targetEl.focus({ preventScroll: true });
    }
  }

  // Voice -------------------------------------------------------------------

  toggleVoice() {
    if (this.voiceState !== 'idle') this.stopVoice();
    else this.startVoice();
  }

  startVoice() {
    if (!this.hasVoice || !this.alive) return;
    if (this.field?.isOpen) this.field.close({ refocus: false });
    clearTimeout(this.voiceTimer);
    this.voiceTimer = null;
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    this.voicePrevQuery = store.query;
    this.voiceHeardAny = false;
    this.voiceLastSearchAt = 0;
    this.voiceState = 'starting';
    this.paintVoiceBtn();
    this.paintQueryLine();
    const ok = listen(spoken(), (ev) => {
      if (!this.alive) return;
      if (ev.state === 'listening') {
        this.voiceState = 'listening';
        this.paintVoiceBtn();
        this.paintQueryLine();
        return;
      }
      if (ev.state === 'heard') {
        const text = (ev.text ?? '').trim().slice(0, 100);
        if (!ev.final) {
          this.voiceState = 'listening';
          this.paintVoiceBtn();
          if (text) {
            this.voiceHeardAny = true;
            this.activeWord = null;
            this.beforeWord = null;
            store.query = text;
            store.genre = null;
            this.paintQueryLine();
            this.schedulePartialVoiceSearch();
          }
          return;
        }
        clearTimeout(this.voiceTimer);
        this.voiceTimer = null;
        this.voiceState = 'idle';
        this.voiceHeardAny = false;
        this.paintVoiceBtn();
        this.activeWord = null;
        this.beforeWord = null;
        store.query = text;
        store.genre = null;
        this.paintQueryLine();
        this.runFinalVoiceSearch();
        return;
      }
      if (ev.state === 'off') {
        clearTimeout(this.voiceTimer);
        this.voiceTimer = null;
        const hadPartial = this.voiceHeardAny;
        this.voiceState = 'idle';
        this.voiceHeardAny = false;
        this.paintVoiceBtn();
        if (hadPartial) {
          store.query = this.voicePrevQuery;
          this.runSearch({ immediate: true });
        }
        this.paintQueryLine();
        this.paint();
      }
    });
    if (!ok) {
      this.voiceState = 'idle';
      this.paintVoiceBtn();
      this.paintQueryLine();
    }
  }

  stopVoice() {
    clearTimeout(this.voiceTimer);
    this.voiceTimer = null;
    this.voiceLandPending = false;
    if (!this.voiceState || this.voiceState === 'idle') return;
    this.voiceState = 'idle';
    this.voiceHeardAny = false;
    stopListening();
    this.paintVoiceBtn();
    this.paintQueryLine();
  }

  schedulePartialVoiceSearch() {
    const run = () => {
      this.voiceTimer = null;
      if (!this.alive || this.voiceState === 'idle') return;
      this.voiceLastSearchAt = Date.now();
      this.runSearch({ immediate: true, fromVoicePartial: true });
      this.paint();
    };
    const elapsed = Date.now() - this.voiceLastSearchAt;
    if (elapsed >= VOICE_PARTIAL_MS) {
      clearTimeout(this.voiceTimer);
      run();
    } else if (!this.voiceTimer) {
      this.voiceTimer = setTimeout(run, VOICE_PARTIAL_MS - elapsed);
    }
  }

  runFinalVoiceSearch() {
    const text = lookFor(store.query);
    if (!text || source.isDemo) {
      this.runSearch({ immediate: true });
      this.landAfterVoice();
      return;
    }
    const key = searchCacheKey({ q: text });
    if (this.currentKey === key && !this.abortCtrl && !this.searchTimer) {
      this.landAfterVoice();
      return;
    }
    this.voiceLandPending = true;
    if (this.inFlightKey === key && this.abortCtrl) return;
    this.runSearch({ immediate: true });
  }

  landAfterVoice() {
    this.voiceLandPending = false;
    if (!this.alive || !this.tv.focus) return;
    this.tv.focus.open = false;
    if (this.wallLines.length > 0) {
      this.searchFocus.gotoWall(0, 0);
    } else if (this.hasVoice) {
      this.searchFocus.gotoLeft(0, 0);
    }
    this.paint();
  }

  landAfterDone() {
    this.doneLandPending = false;
    if (!this.alive || !this.tv.focus) return;
    this.tv.focus.open = false;
    if (this.wallLines.length > 0) {
      this.searchFocus.gotoWall(0, 0);
    } else {
      this.searchFocus.gotoLeft(0, this.fieldCol);
    }
    this.paint();
  }

  landAfterWord() {
    this.wordLandPending = false;
    if (!this.alive || !this.tv.focus) return;
    this.tv.focus.open = false;
    if (this.wallLines.length > 0) {
      this.searchFocus.gotoWall(0, 0);
    }
    this.paint();
  }

  // TvView hooks ------------------------------------------------------------

  beforeKey(name) {
    const wasListening = this.voiceState !== 'idle';
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    if (wasListening) {
      this.stopVoice();
      if (name === 'enter' && this.tv.focusEl === this.voiceBtn) {
        this.paint();
        return true;
      }
    }
    return false;
  }

  peel() {
    if (!this.activeWord) return false;
    const prev = this.beforeWord;
    const prevQuery = prev?.query ?? '';
    this.activeWord = null;
    this.beforeWord = null;
    this.wordLandPending = false;
    store.query = prevQuery;
    store.genre = null;
    const key = this.activeQueryKey();
    if (key === 'browse') {
      this.runSearch({ immediate: true });
    } else {
      const cached = source.cachedSearchResult?.(store.profileId, key);
      if (cached) {
        this.currentKey = key;
        this.applyResults({
          rows: cached.rows ?? [],
          channels: cached.channels ?? [],
          words: cached.words ?? [],
          sameQuestion: false,
          headingText: lookFor(store.query),
          isBrowse: false,
        });
        if (!source.isDemo) this.runSearch({ immediate: true, quiet: true, mergeOnly: true, skipDiary: true });
      } else {
        this.runSearch({ immediate: true });
      }
    }
    if (Number.isInteger(prev?.leftRow)) {
      this.searchFocus.gotoLeft(prev.leftRow, prev.leftCol ?? 0);
    }
    this.paint();
    return true;
  }

  type(key) {
    if (this.tv.loading) return false;
    if (this.voiceState !== 'idle') this.stopVoice();
    this.voiceLandPending = false;
    this.doneLandPending = false;
    this.wordLandPending = false;
    if (key === 'Backspace') {
      if (!this.activeWord && !store.query) return false;
      this.tv.focus.open = false;
      if (this.searchFocus.side === 'wall') this.searchFocus.gotoLeft(this.searchFocus.leftRow, this.searchFocus.leftCol);
      this.deleteOne();
      return true;
    }
    this.tv.focus.open = false;
    if (this.searchFocus.side === 'wall') this.searchFocus.gotoLeft(this.searchFocus.leftRow, this.searchFocus.leftCol);
    if (key === ' ') this.insertSpace();
    else this.insertChar(key.toLowerCase());
    return true;
  }

  toTop() {
    if (!this.tv.focus) return;
    if (this.field?.isOpen) this.field.close({ refocus: false });
    this.tv.focus.open = false;
    this.searchFocus.gotoLeft(0, this.fieldCol);
    this.paint({ now: true });
  }

  snapshot() {
    return {
      focus: this.searchFocus.snapshot(),
      query: store.query,
      genre: store.genre,
      search: {
        word: this.activeWord,
        beforeWord: this.beforeWord,
        key: this.currentKey,
      },
    };
  }

  destroy() {
    this.alive = false;
    this.field?.destroy();
    this.stopVoice();
    this.cancelPending();
  }
}
