// The search menu of the desktop and phone views. The TV has its own, with a keyboard on screen.
import { diary } from './diary.js';
import { button, card, el, emptyCard, genreTile, icon } from './dom.js';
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
import { liveTile } from './live-view.js';
import { source } from './source.js';
import { store } from './store.js';
import { canListen, listen, stopListening } from './voice.js';

const SEARCH_DEBOUNCE_MS = 200;
const VOICE_PARTIAL_MS = 500;

// row(row) draws a row the way this view does.
// channelItem(c, now) draws one matching channel; channelListClass chooses the wrapper class.
export function searchMenu(snap, open, row, { onChannel, channelItem, titleItem, channelListClass = 'wall', maxGenres = Infinity, voice = false } = {}) {
  store.query = snap?.query ?? store.query;
  store.genre = snap?.genre ?? store.genre;
  let activeWord = snap?.search?.word ?? null;
  const hasLive = source.can('liveTv');
  const normalHint = tr(hasLive ? 'search.hint' : 'search.hintNoLive');
  const input = el('input', { type: 'search', class: 'search-input', placeholder: normalHint, 'aria-label': tr('menu.search'), maxlength: 100, autocomplete: 'off', spellcheck: 'false', enterkeyhint: 'search' });
  input.value = activeWord ? activeWord.label : store.query;
  const useVoice = Boolean(voice && canListen());
  let voiceState = 'idle'; // 'idle' | 'starting' | 'listening'
  let voiceTimer = null;
  let voiceLastSearchAt = 0;
  let voiceHeardAny = false;
  let voicePrevQuery = '';
  const voiceBtn = useVoice ? el('button', { type: 'button', class: 'voice-btn', 'aria-label': tr('search.voice') }, icon('mic')) : null;
  const field = voiceBtn ? el('div', { class: 'search-field' }, input, voiceBtn) : input;
  const wordsBar = el('div', { class: 'search-words', hidden: true });
  const popularSlot = el('div', { class: 'search-popular' });
  const body = el('div', { class: 'search-body' });
  const channelBlock = (heading, name) => {
    const list = el('div', { class: channelListClass });
    return { list, node: el('section', { class: `search-live ${name}` }, el('h2', {}, heading), list) };
  };
  const namedBlock = channelBlock(tr('menu.live'), 'is-named'); // channels called like what was typed, above the films
  const liveBlock = channelBlock(tr('search.onTvNow'), 'is-now'); // what is on right now, below them
  liveBlock.node.hidden = true;
  const node = el('section', { class: 'search-menu' }, field, wordsBar, popularSlot, body, liveBlock.node);

  const isDeep = () => Boolean(activeWord || lookFor(store.query) || store.genre);
  const activeKey = () => {
    if (activeWord) return searchCacheKey({ word: activeWord });
    if (store.genre) return searchCacheKey({ genre: store.genre });
    const text = lookFor(store.query);
    return text ? searchCacheKey({ q: text }) : 'browse';
  };

  let browseData = source.isDemo ? { popular: popularRow(), genres: genreTiles() } : source.cachedSearch(store.profileId);
  let displayRows = [];
  let displayWords = [];
  let displayChannels = [];
  let renderedSections = [];
  let currentKey = 'browse';
  let timer = null;
  let pollTimer = null;
  let controller = null;
  let seq = 0;
  let gone = false;

  const paintVoice = () => {
    if (!voiceBtn) return;
    const active = voiceState !== 'idle';
    const openMic = voiceState === 'listening';
    field.classList.toggle('is-listening', active);
    voiceBtn.classList.toggle('is-listening', openMic);
    const hasFilled = Boolean(voiceBtn.querySelector('.icon-mic-on'));
    if (openMic !== hasFilled) voiceBtn.replaceChildren(icon(openMic ? 'micOn' : 'mic'));
    voiceBtn.hidden = !active && (Boolean(input.value) || !canListen());
    input.setAttribute('placeholder', active ? tr('search.say') : normalHint);
  };

  const stopVoice = () => {
    clearTimeout(voiceTimer);
    voiceTimer = null;
    if (voiceState === 'idle') return;
    voiceState = 'idle';
    voiceHeardAny = false;
    stopListening();
    paintVoice();
  };

  const cancelPending = () => {
    clearTimeout(timer);
    timer = null;
    clearTimeout(pollTimer);
    pollTimer = null;
    controller?.abort();
    controller = null;
  };

  const stop = () => {
    gone = true;
    stopVoice();
    cancelPending();
  };

  const paintPopular = () => {
    popularSlot.hidden = isDeep();
    if (browseData?.popular?.items?.length) popularSlot.replaceChildren(row(browseData.popular));
    else popularSlot.replaceChildren();
  };

  const paintWords = (words) => {
    const list = (Array.isArray(words) ? words : []).slice(0, 6);
    displayWords = list;
    wordsBar.hidden = !list.length;
    wordsBar.replaceChildren(...list.map((w) => el('button', {
      type: 'button',
      class: `chip search-word${activeWord?.id === w.id ? ' is-current' : ''}`,
      'data-word-id': w.id,
      onclick: () => pickWord(w),
    }, w.label)));
  };

  const makeTitleNode = (t, i) => (titleItem ? titleItem(t, i) : card(t, { onclick: () => open(t) }));

  const renderBrowse = () => {
    node.classList.remove('is-deep');
    currentKey = 'browse';
    displayRows = [];
    displayChannels = [];
    renderedSections = [];
    paintWords([]);
    paintPopular();
    namedBlock.node.remove();
    liveBlock.node.hidden = true;
    const heading = el('h2', {}, tr('search.browse'));
    const wall = el('div', { class: 'wall' });
    if (browseData?.genres?.length) {
      const genres = browseData.genres.slice(0, maxGenres);
      wall.replaceChildren(...genres.map((g) => genreTile(g, {
        onclick: () => {
          activeWord = null;
          store.genre = g.genre;
          fill({ immediate: true });
          node.scrollTop = 0;
        },
      })));
    } else if (!source.isDemo) {
      wall.replaceChildren(...Array.from({ length: 6 }, emptyCard));
    }
    body.replaceChildren(heading, wall);
  };

  const canPatchRows = (nextRows) => {
    if (!renderedSections.length || nextRows.length < renderedSections.length) return false;
    for (let i = 0; i < renderedSections.length; i++) {
      const prev = renderedSections[i];
      const next = nextRows[i];
      if (prev.id !== next.id || next.items.length < prev.items.length) return false;
      for (let j = 0; j < prev.items.length; j++) {
        if (next.items[j].id !== prev.items[j].id) return false;
      }
    }
    return true;
  };

  const makeRowSection = (r) => {
    const titleNode = store.genre && !activeWord
      ? button(genreName(store.genre), 'back', {
        class: 'btn-text search-back',
        'aria-label': tr('search.allGenres', { genre: genreName(store.genre) }),
        onclick: () => clear(),
      })
      : (r.name || tr('search.results'));
    const wallEl = el('div', { class: 'wall' }, r.items.map((t, i) => makeTitleNode(t, i)));
    const sectionEl = el('section', { class: 'search-row', 'data-row': r.id }, el('h2', {}, titleNode), wallEl);
    return { id: r.id, sectionEl, wallEl, items: [...r.items] };
  };

  const renderResults = (rows, channels, words, text, { sameQuestion = false } = {}) => {
    node.classList.add('is-deep');
    popularSlot.hidden = true;
    paintWords(words);

    const cleanRows = (Array.isArray(rows) ? rows : []).filter((r) => r?.items?.length);
    const cleanChannels = Array.isArray(channels) ? channels : [];
    displayRows = cleanRows;
    displayChannels = cleanChannels;

    const onlyChannels = Boolean(text && !store.genre && !activeWord && !cleanRows.length && cleanChannels.length);

    if (onlyChannels) {
      renderedSections = [];
      body.replaceChildren();
    } else if (!cleanRows.length) {
      renderedSections = [];
      const headingText = store.genre && !activeWord
        ? button(genreName(store.genre), 'back', {
          class: 'btn-text search-back',
          'aria-label': tr('search.allGenres', { genre: genreName(store.genre) }),
          onclick: () => clear(),
        })
        : tr('search.nothing', { text });
      body.replaceChildren(el('h2', {}, headingText));
    } else if (sameQuestion && canPatchRows(cleanRows)) {
      for (let i = 0; i < renderedSections.length; i++) {
        const sec = renderedSections[i];
        const next = cleanRows[i];
        if (next.items.length > sec.items.length) {
          const added = next.items.slice(sec.items.length);
          added.forEach((t, offset) => sec.wallEl.append(makeTitleNode(t, sec.items.length + offset)));
          sec.items = [...next.items];
        }
      }
      for (let i = renderedSections.length; i < cleanRows.length; i++) {
        const sec = makeRowSection(cleanRows[i]);
        renderedSections.push(sec);
        body.append(sec.sectionEl);
      }
    } else {
      renderedSections = cleanRows.map(makeRowSection);
      body.replaceChildren(...renderedSections.map((s) => s.sectionEl));
    }

    const now = new Date();
    const { named, others } = splitChannels(cleanChannels, text);
    for (const [block, found] of [[namedBlock, named], [liveBlock, others]]) {
      block.list.replaceChildren(...found.map((c) => (channelItem ? channelItem(c, now) : liveTile(c, now, { onclick: () => onChannel?.(c) }))));
    }
    if (named.length) body.before(namedBlock.node);
    else namedBlock.node.remove();
    liveBlock.node.hidden = !others.length;
  };

  const fetchBrowse = async () => {
    const res = await source.search(store.profileId, {}, { quiet: true });
    if (gone || !res.ok) return;
    const prevKey = `${browseData?.popular?.items?.map((t) => t.id).join(',')}|${browseData?.genres?.map((g) => g.genre).join(',')}`;
    const nextKey = `${res.data.popular?.items?.map((t) => t.id).join(',')}|${res.data.genres?.map((g) => g.genre).join(',')}`;
    browseData = res.data;
    if (!isDeep() && prevKey !== nextKey) renderBrowse();
  };

  const pickWord = (word) => {
    if (!word || gone) return;
    stopVoice();
    diary.step('search.word', 'search', wordKind(word.id));
    activeWord = word;
    store.genre = null;
    store.query = input.value = word.label;
    paintVoice();
    fill({ immediate: true });
  };

  const fill = ({ immediate = false, fromVoicePartial = false, quiet = false, mergeOnly = false, skipDiary = false } = {}) => {
    cancelPending();
    const text = lookFor(store.query);
    if (!isDeep()) {
      renderBrowse();
      if (!source.isDemo) fetchBrowse();
      return;
    }

    const key = activeKey();
    const word = activeWord;
    const headingText = word ? word.label : (store.genre ? genreName(store.genre) : text);

    if (source.isDemo) {
      if (text && !store.genre && !word && !fromVoicePartial && !skipDiary) diary.searchCount(text);
      const data = find(word ? { word: word.id } : store.genre ? { genre: store.genre } : { q: text }) ?? { rows: [], words: [], isComplete: true };
      const channels = !store.genre && !word && text && hasLive ? searchChannels(text, new Date()) : [];
      currentKey = key;
      source.rememberSearchResult?.(store.profileId, key, {
        rows: data.rows ?? [],
        channels,
        words: data.words ?? [],
        isComplete: true,
      });
      renderResults(data.rows ?? [], channels, data.words ?? [], headingText, { sameQuestion: mergeOnly && currentKey === key });
      return;
    }

    const mySeq = ++seq;
    const hasFind = source.can('find');
    const opts = word
      ? (hasFind ? { word: word.id, quick: true } : (word.genre ? { genre: word.genre } : { q: word.label }))
      : store.genre
        ? { genre: store.genre }
        : (hasFind ? { q: text, quick: true } : { q: text });
    let loggedDiary = skipDiary || fromVoicePartial || Boolean(word) || Boolean(store.genre);
    let cachedChannels = mergeOnly ? [...displayChannels] : null;

    const fetchTurn = async (pollIndex, { isPoll = false } = {}) => {
      if (gone || mySeq !== seq) return;
      timer = null;
      pollTimer = null;
      if (!loggedDiary && text) {
        loggedDiary = true;
        diary.searchCount(text);
      }
      controller?.abort();
      const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
      controller = ctrl;
      const signal = ctrl?.signal;
      const wantLive = !store.genre && !word && Boolean(text) && source.can('liveTv') && !isPoll;
      const [res, liveRes] = await Promise.all([
        source.search(store.profileId, opts, { signal, quiet: quiet || isPoll }),
        wantLive ? source.live(store.profileId, { q: text }, { signal }) : null,
      ]);
      if (controller === ctrl) controller = null;
      if (gone || mySeq !== seq || res.aborted || !res.ok) return;

      const sameQuestion = (isPoll || mergeOnly) && currentKey === key;
      const incomingRows = res.data.rows ?? [];
      const incomingWords = res.data.words ?? [];
      const incomingChannels = wantLive
        ? (liveRes?.ok ? (liveRes.data.channels ?? []) : [])
        : (sameQuestion ? displayChannels : (cachedChannels ?? []));
      if (wantLive) cachedChannels = incomingChannels;

      const nextRows = sameQuestion ? mergeSearchRows(displayRows, incomingRows) : incomingRows;
      const nextWords = sameQuestion ? mergeSearchWords(displayWords, incomingWords) : incomingWords;
      const nextChannels = sameQuestion ? mergeSearchChannels(displayChannels, incomingChannels) : incomingChannels;

      currentKey = key;
      const complete = hasFind ? res.data.isComplete !== false : true;
      source.rememberSearchResult?.(store.profileId, key, {
        rows: nextRows,
        channels: nextChannels,
        words: nextWords,
        isComplete: complete,
      });

      renderResults(nextRows, nextChannels, nextWords, headingText, { sameQuestion });

      if (hasFind && !complete && pollIndex < SEARCH_POLL_MS.length) {
        pollTimer = setTimeout(() => fetchTurn(pollIndex + 1, { isPoll: true }), SEARCH_POLL_MS[pollIndex]);
      }
    };

    if (hasFind || immediate || store.genre || word) {
      fetchTurn(0);
    } else {
      timer = setTimeout(() => fetchTurn(0), SEARCH_DEBOUNCE_MS);
    }
  };

  const schedulePartialVoice = () => {
    const run = () => {
      voiceTimer = null;
      if (gone || voiceState === 'idle') return;
      voiceLastSearchAt = Date.now();
      fill({ immediate: true, fromVoicePartial: true });
    };
    const elapsed = Date.now() - voiceLastSearchAt;
    if (elapsed >= VOICE_PARTIAL_MS) {
      clearTimeout(voiceTimer);
      run();
    } else if (!voiceTimer) {
      voiceTimer = setTimeout(run, VOICE_PARTIAL_MS - elapsed);
    }
  };

  const startVoice = () => {
    if (!voiceBtn || gone) return;
    input.blur?.();
    clearTimeout(voiceTimer);
    voiceTimer = null;
    voicePrevQuery = store.query;
    voiceHeardAny = false;
    voiceLastSearchAt = 0;
    voiceState = 'starting';
    paintVoice();
    const ok = listen(spoken(), (ev) => {
      if (gone) return;
      if (ev.state === 'listening') {
        input.blur?.();
        voiceState = 'listening';
        paintVoice();
        return;
      }
      if (ev.state === 'heard') {
        const text = (ev.text ?? '').trim().slice(0, 100);
        if (!ev.final) {
          voiceState = 'listening';
          if (text) {
            voiceHeardAny = true;
            activeWord = null;
            store.query = input.value = text;
            store.genre = null;
            schedulePartialVoice();
          }
          paintVoice();
          return;
        }
        clearTimeout(voiceTimer);
        voiceTimer = null;
        voiceState = 'idle';
        voiceHeardAny = false;
        activeWord = null;
        store.query = input.value = text;
        store.genre = null;
        paintVoice();
        fill({ immediate: true });
        return;
      }
      if (ev.state === 'off') {
        clearTimeout(voiceTimer);
        voiceTimer = null;
        const hadPartial = voiceHeardAny;
        voiceState = 'idle';
        voiceHeardAny = false;
        if (hadPartial) {
          store.query = input.value = voicePrevQuery;
          fill({ immediate: true });
        }
        paintVoice();
      }
    });
    if (!ok) {
      voiceState = 'idle';
      paintVoice();
    }
  };

  if (voiceBtn) {
    voiceBtn.addEventListener('click', () => {
      if (voiceState !== 'idle') stopVoice();
      else startVoice();
    });
    input.addEventListener('focus', () => { if (voiceState !== 'idle') stopVoice(); });
  }

  // Back from the results to the empty menu. Returns false when it was empty already.
  const clear = () => {
    stopVoice();
    if (!isDeep() && !store.query && !activeWord) return false;
    activeWord = null;
    store.query = input.value = '';
    store.genre = null;
    paintVoice();
    fill();
    return true;
  };

  const snapshot = () => ({
    word: activeWord,
    key: currentKey,
  });

  input.addEventListener('input', () => {
    if (voiceState !== 'idle') stopVoice();
    activeWord = null;
    store.query = input.value;
    store.genre = null;
    paintVoice();
    fill();
  });

  paintVoice();

  // Instant restore from memory when returning from a film, then refresh quietly.
  let restored = false;
  if (snap && isDeep()) {
    const key = activeKey();
    const cached = source.cachedSearchResult?.(store.profileId, key);
    if (cached) {
      currentKey = key;
      const headingText = activeWord ? activeWord.label : (store.genre ? genreName(store.genre) : lookFor(store.query));
      renderResults(cached.rows ?? [], cached.channels ?? [], cached.words ?? [], headingText);
      restored = true;
      if (!source.isDemo) fill({ immediate: true, quiet: true, mergeOnly: true, skipDiary: true });
    }
  }
  if (!restored) fill({ immediate: true });

  return { node, input, clear, stop, snapshot };
}
