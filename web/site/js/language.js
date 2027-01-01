// The words on the screen, in the language of whoever is watching. English is built in; every other language loads as JSON when needed. No DOM in here.
import { EN, NAMES } from '../lang/index.js';
import { pluralOf } from './plurals.js';
import { STRETCHED, stretched } from './stretched.js';
import { RELEASE } from './version.js';

const FALLBACK = 'en';
const LAST_KEY = 'couch-lang';
const WORDS_KEY = 'couch-words';
const own = (object, key) => Object.prototype.hasOwnProperty.call(object, key);

const wrap = (code, data) => ({ ...data, plural: typeof data.plural === 'function' ? data.plural : pluralOf(code) });

const LOADED = { [FALLBACK]: wrap(FALLBACK, EN) };
const pending = new Map();

export const isLanguage = (code) => own(NAMES, code);
export const isLoaded = (code) => code === STRETCHED || own(LOADED, code);

// Every language there is, and what it calls itself.
export const languages = () => Object.keys(NAMES);
export const languageName = (code) => (own(NAMES, code) ? NAMES[code] : '');

// Remember what language this device spoke last so the next visit can fetch it immediately.
export function lastLanguage() {
  try {
    const saved = localStorage.getItem(LAST_KEY);
    return isLanguage(saved) ? saved : null;
  } catch {
    return null;
  }
}

export function rememberLanguage(code) {
  if (!isLanguage(code)) return;
  try { localStorage.setItem(LAST_KEY, code); } catch { /* private mode */ }
}

export function clearLastLanguage() {
  try { localStorage.removeItem?.(LAST_KEY); localStorage.removeItem?.(WORDS_KEY); } catch { /* ignore */ }
}

// The words this device spoke last stay on it, so that the next visit speaks them from the first picture on.
// Another release may say things differently, so its words are fetched again.
function keptWords(code, release) {
  try {
    const kept = JSON.parse(localStorage.getItem(WORDS_KEY));
    return release && kept?.code === code && kept.release === release ? kept.data : null;
  } catch {
    return null;
  }
}

function keepWords(code, release, data) {
  if (!release || lastLanguage() !== code) return;
  try { localStorage.setItem(WORDS_KEY, JSON.stringify({ code, release, data })); } catch { /* full, or private mode */ }
}

// What the device itself speaks, for before anyone chose.
export function deviceLanguage(wanted = navigator.languages || [navigator.language]) {
  for (const code of wanted) {
    if (isLanguage(code)) return code;
    const base = String(code).split('-')[0].toLowerCase();
    if (isLanguage(base)) return base;
    if (base === 'no' && isLanguage('nb')) return 'nb';
  }
  return FALLBACK;
}

function baseUrl() {
  const raw = globalThis.COUCH_BASE;
  return typeof raw === 'string' && raw.trim() ? raw.trim().replace(/\/+$/, '') : '';
}

function langUrls(code) {
  const base = baseUrl();
  if (base) return [`${base}/lang/${code}.json`];
  const inT56 = typeof location !== 'undefined' && /(?:^|\/)t56(?:\/|$)/.test(location.pathname || '');
  const rels = inT56 ? [`../lang/${code}.json`, `lang/${code}.json`] : [`lang/${code}.json`];
  const href = typeof location !== 'undefined' && /^https?:/i.test(location.href || '') ? location.href : '';
  return href ? rels.map((r) => new URL(r, href).href) : rels;
}

export function registerLanguage(code, data) {
  if (!code || !data || typeof data !== 'object' || !data.text || typeof data.text !== 'object') return false;
  LOADED[code] = wrap(code, data);
  reverseCache = null;
  return true;
}

export function unregisterLanguage(code) {
  if (code !== FALLBACK) delete LOADED[code];
  pending.delete(code);
  reverseCache = null;
  if (current === code) current = FALLBACK;
}

export function resetLanguages() {
  for (const code of Object.keys(LOADED)) if (code !== FALLBACK) delete LOADED[code];
  pending.clear();
  reverseCache = null;
  current = FALLBACK;
}

// Takes one language from this device, or fetches its JSON file (plain fetch, relative or COUCH_BASE). Fails silently back to English.
export function loadLanguage(code, { release = RELEASE } = {}) {
  if (code === FALLBACK || code === STRETCHED) return Promise.resolve(true);
  if (!isLanguage(code)) return Promise.resolve(false);
  if (own(LOADED, code)) return Promise.resolve(true);
  if (pending.has(code)) return pending.get(code);
  if (registerLanguage(code, keptWords(code, release))) return Promise.resolve(true);
  if (typeof fetch !== 'function') return Promise.resolve(false);

  const job = (async () => {
    try {
      for (const url of langUrls(code)) {
        try {
          const res = await fetch(url);
          if (!res || !res.ok) continue;
          const data = await res.json();
          if (registerLanguage(code, data)) {
            keepWords(code, release, data);
            return true;
          }
        } catch { /* offline or bad JSON: try fallback URL or stay on English */ }
      }
      return false;
    } finally {
      pending.delete(code);
    }
  })();

  pending.set(code, job);
  return job;
}

let current = FALLBACK;
export const spoken = () => current;
export function speak(code) {
  current = code === STRETCHED || own(LOADED, code) ? code : FALLBACK;
}

const language = () => (current === STRETCHED ? stretched(LOADED[FALLBACK]) : LOADED[current]);

// Whether there is such a text at all.
export const hasText = (key) => own(LOADED[FALLBACK].text, key);

// The text for a key, with its values filled in. A key that a language lacks is said in English.
export function tr(key, values = {}) {
  const active = language();
  const l = own(active.text, key) ? active : LOADED[FALLBACK];
  const found = own(l.text, key) ? l.text[key] : key;
  const text = typeof found === 'string' ? found : found[l.plural(values.n)] || found.other || found.many || Object.values(found)[0];
  return text.replace(/\{(\w+)\}/g, (whole, name) => (own(values, name) ? values[name] : whole));
}

// '4.3' the way this language writes it.
export const decimal = (number) => String(number).replace('.', language().decimal);

let reverseCacheLang = null;
let reverseCache = null;

// Resolves a translated UI label back to its language key (for diary button logging).
export function keyFor(text) {
  const s = typeof text === 'string' ? text.trim() : '';
  if (!s) return null;
  if (reverseCacheLang !== current || !reverseCache) {
    reverseCacheLang = current;
    reverseCache = new Map();
    for (const [k, v] of Object.entries(LOADED[FALLBACK].text)) {
      if (typeof v === 'string' && !v.includes('{')) reverseCache.set(v, k);
    }
    const active = language();
    if (active !== LOADED[FALLBACK]) {
      for (const [k, v] of Object.entries(active.text)) {
        if (typeof v === 'string' && !v.includes('{')) reverseCache.set(v, k);
      }
    }
  }
  return reverseCache.get(s) ?? null;
}
