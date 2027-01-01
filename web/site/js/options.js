// What each person can set for themselves, in the order of their page. No DOM in here.
// `read` decides what may come back out of storage: anything odd becomes what everyone starts with.
import { deviceLanguage, hasText, isLanguage, languageName, languages, spoken, tr } from './language.js';
import { STRETCHED } from './stretched.js';

export const OFF = 'off';
export const ORIGINAL = 'original';
export const SIZES = ['small', 'normal', 'large'];
export const ASK_AFTER = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0]; // episodes in a row without a button pressed; 0 is never
export const ASK_AFTER_AT_FIRST = 3;
export const MAX_LANGUAGES = 10; // service limit: audio 1..10, subtitles 0..10
const PICKS_MOST = 500;
const own = (object, key) => Object.prototype.hasOwnProperty.call(object, key);

// Fallback list of common audio/subtitle languages until /api/languages (or demo) loads.
const BASE_TONGUES = {
  nl: 'Nederlands',
  en: 'English',
  de: 'Deutsch',
  fr: 'Français',
  es: 'Español',
  it: 'Italiano',
  pt: 'Português',
  pl: 'Polski',
  tr: 'Türkçe',
  uk: 'Українська',
  ar: 'العربية',
  ja: '日本語',
  ko: '한국어',
};

let tonguesMap = { ...BASE_TONGUES };
let tongueCodes = Object.keys(tonguesMap);

// ISO 639-2 (3-letter, common in MKV/AVPlay/ExoPlayer tracks) -> ISO 639-1 (2-letter, used by the service).
const ISO3_TO_2 = {
  nld: 'nl', dut: 'nl', eng: 'en', deu: 'de', ger: 'de', fra: 'fr', fre: 'fr',
  spa: 'es', ita: 'it', por: 'pt', pol: 'pl', tur: 'tr', ukr: 'uk', ara: 'ar',
  jpn: 'ja', kor: 'ko', dan: 'da', swe: 'sv', nor: 'no', nob: 'no', nno: 'no',
  fin: 'fi', isl: 'is', ice: 'is', rus: 'ru', zho: 'zh', chi: 'zh', hin: 'hi',
  ell: 'el', gre: 'el', ces: 'cs', cze: 'cs', hun: 'hu', ron: 'ro', rum: 'ro',
  bul: 'bg', hrv: 'hr', srp: 'sr', slk: 'sk', slo: 'sk', slv: 'sl', heb: 'he',
  ind: 'id', msa: 'ms', may: 'ms', tha: 'th', vie: 'vi', fas: 'fa', per: 'fa',
  cat: 'ca', afr: 'af', fry: 'fy', sqi: 'sq', alb: 'sq',
};
const UNKNOWN_LANGS = new Set(['', 'und', 'unk', 'unknown', 'none', 'zxx', 'mul', 'qaa', 'mis']);

// Normalizes a track language tag (e.g. 'eng', 'nld', 'en-US') to a 2-letter code, or '' if unknown.
export function normLang(code) {
  if (typeof code !== 'string') return '';
  const cleaned = code.trim().toLowerCase().replace(/_/g, '-');
  if (!cleaned || UNKNOWN_LANGS.has(cleaned)) return '';
  if (cleaned === ORIGINAL) return ORIGINAL;
  const base = cleaned.split('-')[0];
  if (!base || UNKNOWN_LANGS.has(base)) return '';
  if (own(ISO3_TO_2, base)) return ISO3_TO_2[base];
  return /^[a-z]{2,3}$/.test(base) ? base : '';
}

const displayCache = new Map();
function displayLanguage(code, locale) {
  if (!code || locale === STRETCHED || typeof Intl === 'undefined' || !Intl.DisplayNames) return null;
  try {
    let dn = displayCache.get(locale);
    if (!dn) { dn = new Intl.DisplayNames([locale], { type: 'language' }); displayCache.set(locale, dn); }
    const out = dn.of(code);
    if (!out || out.toLowerCase() === code.toLowerCase()) return null;
    return out[0].toUpperCase() + out.slice(1);
  } catch {
    return null;
  }
}

export function setTongues(entries) {
  if (!entries) {
    tonguesMap = { ...BASE_TONGUES };
  } else if (Array.isArray(entries)) {
    const next = {};
    for (const item of entries) {
      if (item?.code && typeof item.code === 'string') {
        const english = (item.english_name || item.englishName || '').split(';')[0].trim();
        next[item.code] = english || item.name || item.code;
      }
    }
    tonguesMap = Object.keys(next).length ? next : { ...BASE_TONGUES };
  } else {
    tonguesMap = { ...entries };
  }
  tongueCodes = Object.keys(tonguesMap);
}

export const tongues = () => tongueCodes;
const isTongue = (code) => typeof code === 'string' && own(tonguesMap, code);

const onOff = (on) => tr(on ? 'set.on' : 'set.off');

// Always says language names in the app's own language (e.g. "Engels" in Dutch, "Dutch" in English).
export function tongueName(code) {
  if (code === ORIGINAL) return tr('set.original');
  const lower = String(code ?? '').trim().toLowerCase();
  const base = normLang(lower) || lower;
  if (!base) return '';
  if (hasText(`lang.${lower}`)) return tr(`lang.${lower}`);
  if (hasText(`lang.${base}`)) return tr(`lang.${base}`);
  const shown = displayLanguage(base, spoken());
  if (shown) return shown;
  if (own(tonguesMap, code)) return tonguesMap[code];
  if (own(tonguesMap, base)) return tonguesMap[base];
  return languageName(base) || base;
}

const sayLanguage = (code) => (isLanguage(code) ? languageName(code) : tongueName(code));

// Subtitles start in their own language and then English, for as long as they did not change that list.
export const subtitleList = ({ language, subtitles }) => subtitles ?? [...new Set([language, 'en'])].filter(isTongue);

const oneOf = (values, first) => ({ values, first, read: (kept) => (values().includes(kept) ? kept : first()) });
// A list of languages in order. Earlier versions kept only one.
const listOf = (values, first, least) => ({
  values,
  first,
  read: (kept) => {
    const list = [...new Set(typeof kept === 'string' ? [kept] : Array.isArray(kept) ? kept : [])].filter((l) => values().includes(l)).slice(0, MAX_LANGUAGES);
    return list.length || (Array.isArray(kept) && !kept.length && !least) ? list : first();
  },
});

// What somebody chose while watching, for each title: { id: { audio, subtitles } }.
function readPicks(kept) {
  const pick = ({ audio, subtitles }) => ({ ...isTongue(audio) && { audio }, ...(subtitles === OFF || isTongue(subtitles)) && { subtitles } });
  return Object.fromEntries(Object.entries(Object(kept)).filter(([id, p]) => /^[a-z0-9-]{1,80}$/.test(id) && p && typeof p === 'object').slice(0, PICKS_MOST).map(([id, p]) => [id, pick(p)]));
}

export const OPTIONS = [
  { id: 'language', ...oneOf(languages, () => deviceLanguage()), say: ({ language }) => sayLanguage(language), name: sayLanguage },
  { id: 'trailers', ...oneOf(() => [true, false], () => true), say: ({ trailers }) => onOff(trailers), name: onOff },
  { id: 'askAfter', ...oneOf(() => ASK_AFTER, () => ASK_AFTER_AT_FIRST), say: ({ askAfter }) => after(askAfter), name: (n) => after(n) },
  { id: 'audio', isList: true, least: 1, ...listOf(() => [ORIGINAL, ...tongueCodes], () => [ORIGINAL], 1), list: (o) => o.audio, say: ({ audio }) => audio.map(tongueName).join(', ') },
  { id: 'subtitles', isList: true, least: 0, ...listOf(() => tongueCodes, () => null, 0), list: subtitleList, say: (o) => (o.subtitlesOn && subtitleList(o).map(tongueName).join(', ')) || onOff(false) },
  // Not lines of their own on the page.
  { id: 'subtitlesOn', ...oneOf(() => [true, false], () => true), isHidden: true },
  { id: 'subtitleSize', ...oneOf(() => SIZES, () => 'normal'), isHidden: true },
  { id: 'picks', first: () => ({}), read: readPicks, isHidden: true },
];
const after = (n) => (n ? tr('set.after', { n }) : tr('set.never'));

// What was kept for one person. Earlier versions kept only whether trailers may play, true or false,
// and had 'off' in the place of a language for the subtitles.
export function readOptions(kept) {
  const ownKept = typeof kept === 'boolean' ? { trailers: kept } : Object(kept);
  const options = Object.fromEntries(OPTIONS.map(({ id, read }) => [id, read(ownKept[id])]));
  if (ownKept.subtitles === OFF) options.subtitlesOn = false;
  return options;
}

const VALID_CODE = /^[a-z]{2,3}(?:-[A-Za-z0-9]{2,4})?$/;
const cleanCodeList = (list, allowOriginal) => [...new Set(Array.isArray(list) ? list : [])]
  .filter((c) => typeof c === 'string' && ((allowOriginal && c === ORIGINAL) || isTongue(c) || VALID_CODE.test(c)))
  .slice(0, MAX_LANGUAGES);

// Converts the service's settings JSON into our options shape.
export function optionsFromApi(api) {
  const raw = api && typeof api === 'object' ? api : {};
  const language = typeof raw.language === 'string' && (isLanguage(raw.language) || VALID_CODE.test(raw.language))
    ? raw.language : deviceLanguage();
  const audio = cleanCodeList(raw.audio, true);
  const subtitles = Array.isArray(raw.subtitles) ? cleanCodeList(raw.subtitles, false) : [...new Set([language, 'en'])];
  const size = raw.subtitle_size === 'medium' ? 'normal' : SIZES.includes(raw.subtitle_size) ? raw.subtitle_size : 'normal';
  return {
    language,
    trailers: typeof raw.trailers === 'boolean' ? raw.trailers : true,
    askAfter: ASK_AFTER.includes(raw.ask_after) ? raw.ask_after : ASK_AFTER_AT_FIRST,
    audio: audio.length ? audio : [ORIGINAL],
    subtitles,
    subtitlesOn: typeof raw.subtitles_on === 'boolean' ? raw.subtitles_on : true,
    subtitleSize: size,
    picks: {},
  };
}

// Converts our options shape back to the PUT /api/settings body.
export function optionsToApi(options, face) {
  const body = {
    language: options.language,
    trailers: Boolean(options.trailers),
    ask_after: options.askAfter,
    audio: (options.audio?.length ? options.audio : [ORIGINAL]).slice(0, MAX_LANGUAGES),
    subtitles: subtitleList(options).slice(0, MAX_LANGUAGES),
    subtitles_on: Boolean(options.subtitlesOn),
    subtitle_size: options.subtitleSize === 'normal' ? 'medium' : options.subtitleSize,
  };
  if (face && typeof face === 'object' && face.animal && face.colour) body.face = { animal: face.animal, colour: face.colour };
  return body;
}
