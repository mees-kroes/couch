// Writes site/lang/index.js from the JSON files beside it: English built in, plus all codes and names for Settings.
// Run it after adding or editing a language: node scripts/languages.mjs
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';

const folder = new URL('../site/lang/', import.meta.url);
const FILE = /^([a-z]{2,3}(?:-[A-Za-z0-9]+)*)\.json$/;

export function makeIndex() {
  const entries = readdirSync(folder)
    .map((f) => f.match(FILE))
    .filter(Boolean)
    .map((m) => {
      const code = m[1];
      const data = JSON.parse(readFileSync(new URL(m[0], folder), 'utf8'));
      return { code, name: data.name };
    })
    .sort((a, b) => a.name.localeCompare(b.name, 'en') || a.code.localeCompare(b.code));
  const en = JSON.parse(readFileSync(new URL('en.json', folder), 'utf8'));
  const names = Object.fromEntries(entries.map(({ code, name }) => [code, name]));
  return [
    '// Made by scripts/languages.mjs from the JSON files in this folder. Do not edit.',
    `export const NAMES = ${JSON.stringify(names, null, 2)};`,
    '',
    `export const EN = ${JSON.stringify(en, null, 2)};`,
    '',
  ].join('\n');
}

if (process.argv[1] === new URL(import.meta.url).pathname) writeFileSync(new URL('index.js', folder), makeIndex());
