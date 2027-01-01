// Writes site/js/faces.js from the profile pictures, so that the loading screen can move their parts.
// Run it after changing or adding a picture: node scripts/faces.mjs
// A picture has a circle "bg" and a group "head" with ear-left, ear-right, face, eye-left and eye-right.
// Each part has its joint in data-pivot. No mouth, no shading, no body.
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';

const folder = new URL('../site/assets/avatars/', import.meta.url);
export const PARTS = ['ear-left', 'ear-right', 'face', 'eye-left', 'eye-right'];
const PART_RE = new RegExp(`<g class="(${PARTS.join('|')})"([^>]*)>([\\s\\S]*?)</g>`, 'g');
const attributes = (text) => Object.fromEntries([...text.matchAll(/([\w-]+)="([^"]*)"/g)].map(([, key, value]) => [key, value]));

function read(file) {
  const svg = readFileSync(new URL(file, folder), 'utf8');
  const bg = attributes(svg.match(/<circle class="bg"([^>]*)>/)[1]);
  const neck = attributes(svg.match(/<g class="head"([^>]*)>/)[1])['data-pivot'].split(',').map(Number);
  // Keep each picture's own paint order (for example hedgehog and sheep draw ears in front of their face).
  const found = [];
  for (const [, name, props, inside] of svg.matchAll(PART_RE)) {
    found.push({
      name,
      pivot: attributes(props)['data-pivot'].split(',').map(Number),
      shapes: [...inside.matchAll(/<(path|circle)([^>]*?)\/>/g)].map(([, tag, rest]) => [tag, attributes(rest)]),
    });
  }
  if (found.length !== PARTS.length) throw new Error(`${file}: expected ${PARTS.length} parts, got ${found.length}`);
  return { bg: bg.fill, neck, parts: found };
}

export function makeFaces() {
  const faces = Object.fromEntries(readdirSync(folder).filter((f) => f.endsWith('.svg')).sort().map((f) => [f.slice(0, -4), read(f)]));
  return `// Made by scripts/faces.mjs from the pictures in assets/avatars. Do not edit.\nexport const FACES = ${JSON.stringify(faces, null, 1)};\n`;
}

if (process.argv[1] === new URL(import.meta.url).pathname) writeFileSync(new URL('../site/js/faces.js', import.meta.url), makeFaces());
