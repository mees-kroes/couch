import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { makeIndex } from '../scripts/languages.mjs';
import { CATALOG } from '../site/data/catalog.js';
import { WISHES } from '../site/data/wishes.js';
import { DEEPER_ROWS } from '../site/data/rows.js';
import { CUES, videoFiles } from '../site/data/files.js';
import { TONGUES } from '../site/data/tongues.js';
import { CHANNELS } from '../site/data/channels.js';
import { PROFILES } from '../site/data/profiles.js';
import { EN, NAMES } from '../site/lang/index.js';
import { enableDemo } from '../site/js/demo.js';
import { decimal, deviceLanguage, hasText, registerLanguage, resetLanguages, speak, tr, unregisterLanguage } from '../site/js/language.js';
import { pluralOf } from '../site/js/plurals.js';
import { ANIMALS, FACE_COLOURS } from '../site/js/face.js';
import { costLine, genreTiles, search } from '../site/js/library.js';
import { LINE_KINDS } from '../site/js/live-data.js';
import { OPTIONS, SIZES } from '../site/js/options.js';
import { API_GENRES, genreKey } from '../site/js/source.js';
import { STRETCHED, stretched } from '../site/js/stretched.js';
import { install } from './fake-dom.mjs';

enableDemo();

const langFolder = new URL('../site/lang/', import.meta.url);
const jsonFiles = readdirSync(langFolder).filter((f) => /^[a-z]{2,3}(?:-[A-Za-z0-9]+)*\.json$/.test(f)).sort();
const ALL_LANGUAGES = Object.fromEntries(jsonFiles.map((f) => {
  const code = f.slice(0, -5);
  const raw = JSON.parse(readFileSync(new URL(f, langFolder), 'utf8'));
  return [code, { ...raw, plural: pluralOf(code) }];
}));

const en = ALL_LANGUAGES.en;
const formsOf = (text) => (typeof text === 'string' ? { text } : text);
const valuesOf = (text) => [...new Set(Object.values(formsOf(text)).flatMap((s) => s.match(/\{\w+\}/g) ?? []))].sort();
const each = Object.entries({ ...ALL_LANGUAGES, [STRETCHED]: stretched(en) });

test('the list of languages is made from the JSON files that are there, with English built in', () => {
  assert.equal(readFileSync(new URL('../site/lang/index.js', import.meta.url), 'utf8'), makeIndex(), 'run: node scripts/languages.mjs');
  assert.ok(Object.keys(NAMES).length >= 20, 'one may be added, none may get lost');
  assert.deepEqual(Object.keys(NAMES).sort(), Object.keys(ALL_LANGUAGES).sort());
  assert.deepEqual(EN, JSON.parse(readFileSync(new URL('en.json', langFolder), 'utf8')));
});

test('every language has every text, the same values in it, and a form for every number', () => {
  for (const [code, l] of each) {
    assert.ok(l.name && l.decimal && typeof l.plural === 'function', code);
    assert.deepEqual(Object.keys(l.text).sort(), Object.keys(en.text).sort(), code);
    for (const [key, text] of Object.entries(l.text)) {
      assert.deepEqual(valuesOf(text), valuesOf(en.text[key]), `${code} ${key}`);
      assert.equal(typeof text === 'string', typeof en.text[key] === 'string', `${code} ${key}`);
      for (const form of Object.values(formsOf(text))) assert.ok(form.trim(), `${code} ${key}`);
      if (typeof text === 'string') continue;
      for (let n = 0; n <= 120; n++) assert.ok(text[l.plural(n)], `${code} ${key} ${n}`);
    }
  }
});

test('plural rules match every language group, including Slavic, Romanian and French', () => {
  const sample = (code, ns) => ns.map((n) => pluralOf(code)(n));
  assert.deepEqual(sample('en', [0, 1, 2, 5, 21]), ['other', 'one', 'other', 'other', 'other']);
  assert.deepEqual(sample('fr', [0, 1, 2, 5]), ['one', 'one', 'other', 'other']);
  assert.deepEqual(sample('pl', [0, 1, 2, 4, 5, 11, 12, 14, 21, 22, 24, 25, 112, 122]), ['many', 'one', 'few', 'few', 'many', 'many', 'many', 'many', 'many', 'few', 'few', 'many', 'many', 'few']);
  assert.deepEqual(sample('ru', [0, 1, 2, 4, 5, 11, 12, 14, 21, 22, 24, 25, 111, 121]), ['many', 'one', 'few', 'few', 'many', 'many', 'many', 'many', 'one', 'few', 'few', 'many', 'many', 'one']);
  assert.deepEqual(sample('uk', [0, 1, 2, 4, 5, 11, 12, 14, 21, 22, 25]), ['many', 'one', 'few', 'few', 'many', 'many', 'many', 'many', 'one', 'few', 'many']);
  assert.deepEqual(sample('cs', [0, 1, 2, 4, 5, 21, 22]), ['other', 'one', 'few', 'few', 'other', 'other', 'other']);
  assert.deepEqual(sample('ro', [0, 1, 2, 19, 20, 99, 100, 101, 119, 120]), ['few', 'one', 'few', 'few', 'other', 'other', 'other', 'few', 'few', 'other']);
  assert.deepEqual(sample('tr', [0, 1, 2, 5]), ['other', 'other', 'other', 'other']);
  assert.deepEqual(sample('hu', [0, 1, 2, 5]), ['other', 'other', 'other', 'other']);

  for (const code of ['pl', 'ru', 'uk', 'cs', 'ro', 'fr']) registerLanguage(code, ALL_LANGUAGES[code]);
  speak('pl');
  assert.deepEqual([1, 2, 5, 21, 22].map((n) => tr('seasons', { n })), ['1 sezon', '2 sezony', '5 sezonów', '21 sezonów', '22 sezony']);
  speak('ru');
  assert.deepEqual([1, 2, 5, 11, 21].map((n) => tr('seasons', { n })), ['1 сезон', '2 сезона', '5 сезонов', '11 сезонов', '21 сезон']);
  speak('uk');
  assert.deepEqual([1, 2, 5, 21].map((n) => tr('episodes', { n })), ['1 серія', '2 серії', '5 серій', '21 серія']);
  speak('cs');
  assert.deepEqual([1, 2, 5, 22].map((n) => tr('episodes', { n })), ['1 díl', '2 díly', '5 dílů', '22 dílů']);
  speak('ro');
  assert.deepEqual([0, 1, 2, 19, 20, 101].map((n) => tr('seasons', { n })), ['0 sezoane', '1 sezon', '2 sezoane', '19 sezoane', '20 de sezoane', '101 sezoane']);
  speak('fr');
  assert.deepEqual([0, 1, 2].map((n) => tr('seasons', { n })), ['0 saison', '1 saison', '2 saisons']);
  resetLanguages();
});

test('every key in the code has a text, and every text is used', () => {
  const files = ['about', 'ask', 'bridge', 'clock', 'connect', 'context', 'demo', 'desktop', 'diary', 'dislike', 'dom', 'early', 'face', 'face-pick', 'fresh', 'history', 'keep', 'library', 'live', 'live-data', 'live-number', 'live-pic', 'live-player', 'live-view', 'loading', 'main', 'me', 'menus', 'nav', 'next', 'opening', 'options', 'panel', 'phone', 'player', 'plurals', 'rail', 'search', 'shown', 'source', 'stage', 'trailer', 'tv', 'tv-field', 'tv-search', 'update', 'vtt', 'waiting', 'watched', 'why'];
  const code = files.map((f) => readFileSync(new URL(`../site/js/${f}.js`, import.meta.url), 'utf8')).join('\n');
  const named = new Set([...code.matchAll(/'([a-z]+(?:\.[\w.-]+)?)'/g)].map((m) => m[1]));
  for (const [, call] of code.matchAll(/\btr\(('[^']+')/g)) assert.ok(hasText(call.slice(1, -1)), call);
  const made = [
    ...['home', 'search', 'pick', 'saved', 'live'].map((id) => `menu.${id}`),
    ...CATALOG.flatMap((t) => t.genres.map((g) => `genre.${g}`)),
    ...API_GENRES.map((g) => `genre.${genreKey(g)}`),
    ...API_GENRES.map((g) => `like.${genreKey(g)}`),
    ...Object.values(DEEPER_ROWS).flat().filter((r) => r.genre).map((r) => `like.${r.genre}`),
    ...WISHES.flatMap(({ key, each: both }) => (both ? [`${key}.movie`, `${key}.episode`] : [key])),
    ...['movie', 'episode'].flatMap((w) => [`wait.none.${w}`, `wait.notPlayable.${w}`, `wait.fetching.${w}`]), 'wait.notPlayable.channel',
    ...['web', 'tv'].map((r) => `release.${r}`),
    ...Object.keys(TONGUES).map((code) => `lang.${code}`),
    ...Object.keys(NAMES).map((code) => `lang.${code}`),
    ...ANIMALS.map((a) => `animal.${a}`),
    ...FACE_COLOURS.map((c) => `colour.${c}`),
    ...['off', 'on', 'failed'].map((s) => `trailer.${s}`),
    ...OPTIONS.filter((o) => !o.isHidden).map((o) => `set.${o.id}`),
    ...SIZES.map((s) => `size.${s}`),
    ...['recap', 'intro', 'ad', 'preview'].flatMap((kind) => [`part.${kind}`, `skip.${kind}`]), 'part.credits', 'skipped.intro', 'skipped.ad',
    'country.nl', 'country.be', 'country.de',
    ...LINE_KINDS.map((kind) => `live.kind.${kind === 'documentary' ? 'documentaries' : kind}`),
  ];
  for (const key of made) assert.ok(hasText(key), key);
  const known = new Set([...named, ...made]);
  for (const key of Object.keys(en.text)) assert.ok(known.has(key) || /^(like|genre\.short|lang)\./.test(key), `${key} is not used`);
});

test('a missing text is said in English, with the plural of English', () => {
  registerLanguage('xx', { name: 'X', decimal: ',', plural: () => 'few', text: { back: 'Xback' } });
  speak('xx');
  assert.equal(tr('back'), 'Xback');
  assert.equal(tr('episodes', { n: 1 }), '1 episode');
  assert.equal(tr('no.such.key'), 'no.such.key');
  unregisterLanguage('xx');
  speak('xx');
  assert.equal(tr('back'), 'Back');
  speak('constructor');
  assert.equal(tr('back'), 'Back');
});

test('values go in as they are, also when they look like code', () => {
  speak('en');
  assert.equal(tr('who.continue', { name: '{name} $& <b>' }), 'Continue as {name} $& <b>');
});

test('numbers and lengths inside sentences, in English and Dutch', () => {
  registerLanguage('nl', ALL_LANGUAGES.nl);
  const film = { kind: 'movie', runtime: 166 };
  const series = { kind: 'series', seasons: [{ n: 1, episodes: [1, 2, 3].map((n) => ({ n, name: 'x', runtime: 55 })) }] };
  const say = (code) => {
    speak(code);
    return [...costLine(film), ...costLine(film, { at: 0.5 }), ...costLine({ kind: 'movie', runtime: 60 }), ...costLine(series), ...costLine(series, { s: 1, e: 2, at: 0 }), ...costLine(series, { s: 1, e: 3, at: 0 }), tr('next.in', { n: 1 }), decimal('4.3')];
  };
  assert.deepEqual(say('en'), ['2h 46m', '1h 23m left', '1h', '55m an episode', '3 episodes', '55m', '2 episodes left', '55m', 'last episode of the season', 'Next episode in 1 second', '4.3']);
  assert.deepEqual(say('nl'), ['2u 46m', 'nog 1u 23m', '1 uur', '55 min per aflevering', '3 afleveringen', '55 min', 'nog 2 afleveringen', '55 min', 'laatste aflevering van het seizoen', 'Volgende aflevering over 1 seconde', '4,3']);
  assert.ok(search('documentaire').length > 2, 'genres can be found by their Dutch name');
  assert.ok(genreTiles().some((g) => g.name === 'Documentaire'));
  resetLanguages();
});

test('before anyone chose, the language of the device counts', () => {
  assert.deepEqual(
    [['nl-NL', 'en'], ['nl'], ['fr-FR', 'nl'], ['zz-ZZ', 'nl'], ['no'], ['xx'], [], ['constructor']].map((w) => deviceLanguage(w)),
    ['nl', 'nl', 'fr', 'nl', 'nb', 'en', 'en', 'en'],
  );
});

test('the made-up language is at least 40% longer and uses other alphabets', () => {
  const l = stretched(en);
  for (const [key, text] of Object.entries(en.text)) {
    for (const [form, words] of Object.entries(formsOf(text))) {
      const long = formsOf(l.text[key])[form];
      assert.ok(long.replace(/\{\w+\}/g, '').length >= 1.4 * words.replace(/\{\w+\}/g, '').length, `${key}: ${long}`);
      assert.match(long, /^\[.*\]$/);
    }
  }
  assert.match(l.text['menu.pick'], /\p{Script=Cyrillic}/u);
  assert.match(l.text['about.sources'], /\p{Script=Greek}/u);
});

// Everything that is not data must be in the made-up language. A text that was written straight into the code shows up here.
let run = 0;
const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };
async function open(url) {
  const page = install({ url });
  await import(`../site/js/main.js?language=${run++}`);
  return page;
}
const data = new Set([
  ...CATALOG.flatMap((t) => [t.name, t.synopsis, ...t.cast, ...(t.seasons ?? []).flatMap((s) => s.episodes.flatMap((e) => [e.name, e.synopsis]))]),
  ...CHANNELS.flatMap((c) => [c.name, c.mark, ...c.shows.map(([name]) => name)]),
  ...PROFILES.map((p) => p.name),
  ...Object.values(CUES), ...videoFiles({ id: 'sintel' }).map((f) => f.from), 'Full HD', 'HDR', 'HD', 'SD', '4K',
  ...Object.values(TONGUES), ...Object.values(NAMES),
  'The Movie Database (TMDB)', 'This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.',
  'Information courtesy of IMDb (https://www.imdb.com). Used with permission.',
  'Contains information from IntroDB (https://introdb.app), which is made available under the Open Database License (ODbL).',
].filter(Boolean));
const longest = [...data].sort((a, b) => b.length - a.length);
function left(text) { // charge, harbour and zzzz are typed below
  let rest = text.replace(/\b(charge|harbour|zzzz)\b/g, '');
  for (const d of longest) if (rest.includes(d)) rest = rest.split(d).join('');
  for (let i = 0; i < 6; i++) rest = rest.replace(/\[[^[\]]*\]/g, '');
  return rest;
}
function texts(node) {
  const own = ['aria-label', 'placeholder', 'title', 'alt'].map((k) => node.getAttribute(k)).filter(Boolean);
  return [...own, ...node.childNodes.flatMap((c) => (typeof c === 'string' ? [c] : texts(c)))];
}

test('no text is written straight into the code', async () => {
  const routes = ['', '&connect=1', '#/home', '#/settings', '#/face', '#/pick', '#/saved', '#/history', '#/search', '#/live', '#/live/be', '#/channel/matinee', '#/channel/canal-sport', '#/about', '#/title/charge', '#/title/orbital-horizon', '#/title/sintel', '#/play/charge', '#/play/orbital-horizon/2/3', '&ending=1#/play/orbital-horizon/2/3', '&ending=ask#/play/orbital-horizon/2/3', '&find=20#/title/sintel', '&find=0&nothing=1#/title/orbital-horizon'];
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const route of routes) {
      const page = await open(`http://127.0.0.1/?demo=1&trailers=on&view=${view}&chrome=0&lang=${STRETCHED}${route.startsWith('#') ? '&find=0' : ''}&profile=alex${route}`);
      const press = (selector) => page.screen.querySelector(selector)?.click();
      const look = (when) => { for (const text of texts(page.screen)) assert.doesNotMatch(left(text), /\p{L}{2}/u, `${view} ${route} ${when}: ${text}`); };
      look('open');
      document.watcher?.fn([{ isIntersecting: true }]);
      document.watcher?.fn([{ isIntersecting: true }]);
      document.watcher?.fn([{ isIntersecting: true }]);
      look('scrolled down');
      if (route.includes('settings')) {
        press('.setting');
        look('choices');
        for (const at of [3, 4]) {
          page.press('Escape');
          page.screen.querySelectorAll('.setting')[at].click();
          look('a list of languages');
          page.screen.querySelector('.ask-buttons').querySelector('.btn').click();
          look('one language');
        }
      }
      if (route.includes('find=')) { press('.btn-main'); assert.ok(page.screen.querySelector('.loading'), route); look('loading'); }
      if (route === '#/home') { press('.card-dots'); look('menu'); }
      if (route.includes('play')) { for (const menu of ['.player-languages', '.player-quality']) {
          press(menu);
          look(menu);
          press('.panel-try');
          look(`${menu} not right`);
          if (menu === '.player-languages') { press('.choice-others'); look('more languages'); }
        }
      }
      if (route.includes('title/sintel')) { press('.btn-download'); look('download'); }
      if (route === '#/settings') { press('.me-logout'); look('log out ask'); }
      if (route === '#/search') {
        const input = page.screen.querySelector('.search-input');
        for (const text of ['charge', 'harbour', 'zzzz']) {
          if (input) { input.value = text; input.fire('input'); } else for (const ch of text) page.press(ch);
          look(text);
          if (!input) for (let i = 0; i < text.length; i++) page.press('Backspace');
        }
      }
      assert.equal(page.screen.getAttribute('lang'), STRETCHED);
    }
  }
  resetLanguages();
});

// There is no layout here, so this reckons with a wide letter. It is for the lines that cannot wrap.
function tabWidth(word, size) {
  let em = 0;
  for (const ch of word) {
    if ('ilIjtfr1|!.,:;\'’ -'.includes(ch)) em += 0.33;
    else if ('mwMWЖШЩЮФΩΨ'.includes(ch)) em += 0.85;
    else if (/[A-ZА-ЯЁΑ-ΩΆΈΉΊΌΎΏ]/.test(ch)) em += 0.7;
    else if (/[а-яёα-ωάέήίόύώїієґ]/.test(ch)) em += 0.6;
    else em += 0.56;
  }
  return em * size;
}

test('lines that cannot wrap have room for every language', () => {
  const LETTER = 0.6;
  const title = CATALOG.map((t) => t.name).sort((a, b) => b.length - a.length)[0];
  const lines = {
    'TV, wrong code': [32, 1800, () => tr('connect.wrong')],
    'TV, wait seconds': [32, 1800, () => tr('connect.waitSeconds', { n: 59 })],
    'TV, wait minutes': [32, 1800, () => tr('connect.waitMinutes', { n: 5 })],
    'TV, away': [28, 1800, () => tr('status.away')],
    'TV, the longest row name': [28, 1740, () => tr('row.watched', { title })],
    'TV, length and seasons': [30, 980, () => `4,3 ${costLine({ kind: 'series', seasons: Array.from({ length: 12 }, () => ({ episodes: [{ runtime: 95 }] })) }).join(' · ')}`],
    'TV, last episode': [30, 980, () => `4,3 ${costLine({ kind: 'series', seasons: [{ n: 1, episodes: [{ n: 1, runtime: 95 }] }] }, { s: 1, e: 1, at: 0 }).join(' · ')}`],
    'TV, two answers': [28, 1880, () => ['watching.open', 'watching.remove'].map((k) => tr(k)).join('') + '      '],
    'desktop, length and seasons': [18, 640, () => `4,3 ${costLine({ kind: 'series', seasons: Array.from({ length: 12 }, () => ({ episodes: [{ runtime: 95 }] })) }).join(' · ')}`],
  };
  const tabRoom = (360 - 8) / 5 - 4; // 360px phone, 5 tabs, 4px bar padding and 2px tab padding on each side
  for (const [code, l] of Object.entries(ALL_LANGUAGES)) registerLanguage(code, l);
  for (const [code] of each) {
    speak(code);
    for (const [name, [size, room, say]] of Object.entries(lines)) assert.ok(say().length * size * LETTER <= room, `${code} ${name}: ${say()}`);
    if (code === STRETCHED) continue;
    for (const id of ['home', 'search', 'pick', 'saved', 'live']) {
      const label = tr(`menu.${id}`);
      assert.ok(tabWidth(label, 12) <= tabRoom, `${code} phone tab ${id}: ${label}`);
    }
  }
  resetLanguages();
});
