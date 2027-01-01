// Writes <link rel="modulepreload"> tags into site/index.html for every static ES module the first page needs.
// Run it after adding or changing static imports: node scripts/preload.mjs
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';

const siteDir = new URL('../site/', import.meta.url).pathname;
const ENTRY = 'js/main.js';
const STATIC_IMPORT = /^\s*(?:import|export)\b[^'"]*?\bfrom\s+['"](\.[^'"]+)['"]|^\s*import\s+['"](\.[^'"]+)['"]/gm;

export function modulePreloads(entry = ENTRY) {
  const seen = new Set();
  const queue = [resolve(siteDir, entry)];
  while (queue.length) {
    const file = queue.shift();
    const rel = relative(siteDir, file).replace(/\\/g, '/');
    if (seen.has(rel)) continue;
    seen.add(rel);
    const src = readFileSync(file, 'utf8');
    for (const match of src.matchAll(STATIC_IMPORT)) {
      const spec = match[1] || match[2];
      queue.push(resolve(dirname(file), spec));
    }
  }
  return [...seen].sort();
}

export function updateIndexHtml(html) {
  const stripped = html.replace(/<link rel="modulepreload" href="[^"]+">\r?\n/g, '');
  const tags = modulePreloads().map((href) => `<link rel="modulepreload" href="${href}">\n`).join('');
  if (!stripped.includes('<script src="js/couch-player.js">')) {
    throw new Error('Could not find <script src="js/couch-player.js"> in site/index.html');
  }
  return stripped.replace('<script src="js/couch-player.js">', `${tags}<script src="js/couch-player.js">`);
}

if (process.argv[1] === new URL(import.meta.url).pathname) {
  const htmlPath = resolve(siteDir, 'index.html');
  writeFileSync(htmlPath, updateIndexHtml(readFileSync(htmlPath, 'utf8')));
}
