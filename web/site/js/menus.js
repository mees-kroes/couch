// What stands in the two menus of the player. How they look and move is in panel.js, what is chosen in files.js.
import { el } from './dom.js';
import {
  audioNow, following, inQuality, nextVideo, placeIn, preceding, qualityRows, spokenIn, subtitlesIn, subtitlesNow, wordsMenu,
} from './files.js';
import { tr } from './language.js';
import { SIZES, tongueName } from './options.js';
import { choice, step, steps } from './panel.js';
import { store } from './store.js';

const LINES_MOST = 4; // spoken languages in the menu itself

const span = (name, text) => el('span', { class: name }, text);
const name = (text) => span('choice-name', text);
const beside = (text) => span('choice-note', text);

// "Not right?", and beside it the way out: another one, at once. Who refused one finds the way back where the question
// stood. So nothing moves, and pressing again at the same spot is the same button.
function notRight(files, now, take, next = following(files, now)) {
  const before = preceding(files, now);
  return el('div', { class: 'panel-fix', role: 'group', 'aria-label': tr('fix.title') },
    before && store.refused.has(before.id)
      ? el('button', { type: 'button', class: 'btn btn-text panel-before', onclick: () => take(before, false) }, tr('fix.previous'))
      : span('panel-fix-ask', tr('fix.title')),
    el('button', { type: 'button', class: 'btn btn-text panel-try', 'data-stay': 'try', disabled: !next, onclick: () => next && take(next, true) }, tr(next ? 'fix.next' : 'fix.none')));
}

// Two beside each other, so that all languages fit cleanly.
const pairs = (nodes) => nodes.map((node, i) => (i % 2 ? null : [node, nodes[i + 1]].filter(Boolean)));
const moreLanguages = (player, kind, lines) => choice([name(tr('words.more'))], {
  kind,
  more: true,
  act: () => player.panel.open(() => ({ title: tr('words.more'), columns: [{ lines: pairs(lines()) }] })),
});

// Quality --------------------------------------------------------------------

function qualityStatus(player, file) {
  if (player.coming && player.coming.quality === file.quality) return tr('quality.switching');
  if (player.failedQuality === file.quality) return tr('quality.failed');
  if (!file.instant && file.id !== player.video?.id) return tr('quality.wait');
  return null;
}

export function qualityMenu(player) {
  if (player.isKept) {
    return {
      title: tr('quality.title'),
      columns: [{ name: tr('quality.title'), lines: [el('p', { class: 'panel-kept' }, tr('keep.onPhone'))] }],
    };
  }
  const { route, video, coming, session } = player;
  const rows = qualityRows(route, video, session).map((file) => {
    const status = qualityStatus(player, file);
    return choice(
      [name(file.quality), status && beside(status)],
      { kind: 'quality', on: file.id === video?.id, act: () => player.useVideo(file) },
    );
  });

  const extra = video && notRight(
    inQuality(route, video.quality, session), video,
    (file, refuse) => (coming && !player.canSwap) || player.useVideo(file, refuse), nextVideo(route, video, session),
  );

  return {
    title: tr('quality.title'),
    columns: [{ name: tr('quality.title'), lines: [...rows, extra] }],
  };
}

// Audio and subtitles --------------------------------------------------------

function voice(player, code) {
  const { route, video, session } = player;
  return choice([name(tongueName(code))], { on: audioNow(route, video, session) === code, act: () => player.useAudio(code) });
}

function audioLines(player) {
  const { route, video, session } = player;
  const all = spokenIn(video, session);
  if (all.length < 2) return [];
  const now = audioNow(route, video, session);
  if (all.length <= LINES_MOST) return all.map((code) => voice(player, code));
  const first = [now, ...all.filter((l) => l !== now)].slice(0, LINES_MOST - 1);
  const others = () => all.filter((l) => !first.includes(l)).map((code) => voice(player, code));
  return [...first.map((code) => voice(player, code)), moreLanguages(player, 'choice-voices', others)];
}

function language(player, code) {
  const { route, video, words, session } = player;
  const now = words?.language === code;
  const file = now ? words : subtitlesNow(route, video, code, session);
  const note = now ? wordsStatus(player) : !file && tr('words.none');
  return choice([name(tongueName(code)), note && beside(note)], { on: now, disabled: !file, act: () => player.useLanguage(code) });
}

// Three letters, as big as what they stand for.
const textSizes = (player) => steps(tr('words.size'), SIZES.map((size) => step('A', {
  kind: `letter letter-${size}`,
  name: tr(`size.${size}`),
  on: store.me.options.subtitleSize === size,
  act: () => player.resize(size),
})));

// What there is to say about the words on the screen. Of the others nobody knows more than that they are there.
function wordsStatus({ route, video, words, session, isFetchingWords }) {
  if (isFetchingWords) return tr('quality.switching');
  const good = subtitlesIn(route, video, words.language, session).filter((f) => !store.broken.has(f.id));
  const at = placeIn(good, words);
  if (at > 0) return tr('of', { n: at + 1, count: good.length });
  return words.sure ? null : tr('words.unsure');
}

function subtitleLines(player) {
  const { route, video, words, session } = player;
  const { first, others } = wordsMenu(route, video, session);
  return [
    choice([name(tr('set.off'))], { on: !words, act: () => player.useLanguage(null) }),
    ...first.map((code) => language(player, code)),
    others.length > 0 && moreLanguages(player, 'choice-others', () => wordsMenu(route, video, session).others.map((code) => language(player, code))),
    words && textSizes(player),
    words && notRight(subtitlesIn(route, video, words.language, session), words, (file, refuse) => player.useSubtitles(file, refuse)),
  ];
}

export function languageMenu(player) {
  const audio = audioLines(player);
  const subs = subtitleLines(player);
  const columns = audio.length >= 2
    ? [{ name: tr('set.audio'), lines: audio }, { name: tr('set.subtitles'), lines: subs }]
    : [{ name: tr('set.subtitles'), lines: subs }];
  return {
    title: tr('player.languages'),
    columns,
    start: columns.length > 1 ? 1 : 0,
  };
}
