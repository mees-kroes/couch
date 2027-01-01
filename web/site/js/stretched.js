// A made-up language for trying out the design: every English text at least 40% longer, in brackets, with letters
// from other alphabets. A bracket that is missing on the screen means that a text was cut off.
// It is not in the settings. The preview shows it with ?lang=stretched.
export const STRETCHED = 'stretched';

const LETTERS = { a: 'á', c: 'č', d: 'ď', e: 'ë', g: 'ğ', i: 'í', l: 'ł', n: 'ñ', o: 'ő', r: 'ř', s: 'š', t: 'ť', u: 'ů', y: 'ÿ', z: 'ž', A: 'Å', S: 'Š', T: 'Ť' };
const MORE = 'жизнь λόγος щука ψυχή ';
const LONGER = 1.4;
const VALUE = /\{\w+\}/g;

function stretch(text) {
  const { length } = text.replace(VALUE, '');
  const extra = Math.max(1, Math.ceil(length * LONGER) - length - 2);
  const tail = MORE.repeat(Math.ceil(extra / MORE.length)).slice(0, extra).replace(/ $/, 'ж');
  return `[${text.replace(/\{\w+\}|[a-z]/gi, (m) => LETTERS[m] || m)}${tail}]`;
}

let made = null;
export function stretched(english) {
  if (made) return made;
  const text = {};
  for (const key of Object.keys(english.text)) {
    const found = english.text[key];
    if (typeof found === 'string') { text[key] = stretch(found); continue; }
    text[key] = {};
    for (const form of Object.keys(found)) text[key][form] = stretch(found[form]);
  }
  made = Object.assign({}, english, { name: STRETCHED, text });
  return made;
}
