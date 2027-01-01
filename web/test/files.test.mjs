import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { dirname, join, normalize } from 'node:path';
import { test } from 'node:test';
import { renderCredits } from '../scripts/demo-art.mjs';
import { updateIndexHtml } from '../scripts/preload.mjs';
import { CATALOG } from '../site/data/catalog.js';
import { PROFILES } from '../site/data/profiles.js';

const root = new URL('..', import.meta.url).pathname;
const site = join(root, 'site');
const walk = (dir) => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)]));
const exists = (path) => { assert.ok(statSync(path, { throwIfNoEntry: false })?.size > 0, `missing ${path}`); };
const text = (path) => readFileSync(path, 'utf8');
const IMDB_CREDIT = 'Information courtesy of IMDb (https://www.imdb.com). Used with permission.';
const INTRODB_CREDIT = 'Contains information from IntroDB (https://introdb.app), which is made available under the Open Database License (ODbL).';
const code = walk(site).filter((f) => /\.(html|css|js)$/.test(f));

test('every picture in the data exists', () => {
  for (const t of CATALOG) {
    for (const file of [t.card, t.hero, t.clean, t.logo, t.poster, ...(t.seasons ?? []).flatMap((s) => s.episodes.map((e) => e.still))]) if (file) exists(join(site, file));
    assert.ok(t.hero && t.clean, t.id);
  }
  for (const p of PROFILES) exists(join(site, p.avatar));
});

test('every file named in the page, the styles and the modules exists, with a relative path', () => {
  for (const file of code) {
    const src = text(file);
    const found = [];
    if (file.endsWith('.html')) found.push(...[...src.matchAll(/(?:src|href)="([^"]+)"/g)].map((m) => [m[1], site]));
    if (file.endsWith('.css')) found.push(...[...src.matchAll(/url\(([^)]+)\)/g)].map((m) => [m[1], dirname(file)]));
    if (file.endsWith('.js')) {
      found.push(...[...src.matchAll(/from '(\.[^']+)'/g)].map((m) => [m[1], dirname(file)]));
      found.push(...[...src.matchAll(/'(assets\/[^']+)'/g)].map((m) => [m[1], site]));
    }
    for (const [ref, base] of found) {
      assert.ok(!ref.startsWith('/') && !ref.includes('://'), `${file}: ${ref}`);
      exists(normalize(join(base, ref)));
    }
  }
});

test('the page fits a strict content security policy', () => {
  for (const file of code) {
    // The credits IMDb and IntroDB ask for name their addresses. They are plain text and never loaded.
    const src = file.endsWith('js/about.js') ? text(file).replace(IMDB_CREDIT, '').replace(INTRODB_CREDIT, '') : text(file);
    assert.ok(!/innerHTML|outerHTML|insertAdjacentHTML|document\.write|\beval\(|new Function/.test(src), file);
    assert.ok(!/setAttribute\('style'/.test(src), file);
    if (file.includes('/vendor/')) continue; // names of hosts in a library are only words in it: the web server lets it reach none of them
    const hosts = [...src.matchAll(/https?:\/\/([\w.-]+)/g)].map((m) => m[1]).filter((h) => h !== 'www.w3.org');
    for (const host of hosts) assert.equal(host, 'www.youtube-nocookie.com', file);
  }
  const html = text(join(site, 'index.html'));
  assert.ok(!/<style|style=|\son\w+=/.test(html));
  for (const [, attrs, body] of html.matchAll(/<script([^>]*)>([^<]*)<\/script>/g)) assert.ok(/src=/.test(attrs) && !body.trim());
});

test('styles animate only transform and opacity', () => {
  let gridExceptions = 0;
  for (const file of code.filter((f) => f.endsWith('.css'))) {
    for (const [line] of text(file).matchAll(/^[^\n]*transition:[^\n]*$/gm)) {
      for (const [, value] of line.matchAll(/transition:([^;}]+)/g)) {
        const cleaned = value.replace(/cubic-bezier\([^)]*\)/g, '').trim();
        if (file.endsWith('css/player.css') && /^\.desk \.player-opener-word\b/.test(line.trim()) && /^grid-template-columns\b/.test(cleaned)) {
          gridExceptions += 1;
          assert.ok(!/,\s*(?!0|1|transform\b|opacity\b)[a-z]/.test(cleaned), `${file}: ${value}`);
          continue;
        }
        assert.match(cleaned, /^(transform|opacity|none)\b/, `${file}: ${value}`);
        assert.ok(!/,\s*(?!0|1|transform\b|opacity\b)[a-z]/.test(cleaned), value);
      }
    }
  }
  assert.equal(gridExceptions, 1, 'exactly one grid-template-columns exception under .desk');
});

test('the artwork stays under 150 MB', () => {
  assert.ok(walk(site).reduce((sum, f) => sum + statSync(f).size, 0) < 150e6);
});

test('the sample artwork in site/art stays under 7 MB', () => {
  const artDir = join(site, 'art');
  assert.ok(walk(artDir).reduce((sum, f) => sum + statSync(f).size, 0) < 7e6);
});

test('every picture in site/art is in CREDITS.md and every entry in CREDITS.md exists with an open licence', () => {
  const artDir = join(site, 'art');
  const onDisk = walk(artDir).map((f) => f.slice(artDir.length + 1).replace(/\\/g, '/')).filter((f) => f !== 'CREDITS.md').sort();
  assert.ok(onDisk.length > 0);
  const creditsText = text(join(artDir, 'CREDITS.md'));
  assert.equal(creditsText, renderCredits().text, 'run: node scripts/demo-art.mjs --credits-only');
  assert.match(creditsText, /cropped, made smaller and saved anew/i);
  const rows = [...creditsText.matchAll(/^\|\s*`([^`]+)`\s*\|\s*([^|]+)\|\s*([^|]+)\|\s*([^|]+)\|\s*([^|]+)\|$/gm)]
    .map(([, file, title, maker, licence, source]) => ({ file: file.trim(), title: title.trim(), maker: maker.trim(), licence: licence.trim(), source: source.trim() }));
  const listed = rows.map((r) => r.file);
  assert.equal(new Set(listed).size, listed.length, 'duplicate entry in CREDITS.md');
  assert.deepEqual([...listed].sort(), onDisk);
  for (const r of rows) {
    assert.ok(r.title && r.maker && r.licence && r.source.includes('https://'), `${r.file}: incomplete credit`);
    assert.doesNotMatch(r.licence, /\b(NC|ND|SA)\b|NonCommercial|NoDerivatives|ShareAlike/i, `${r.file}: forbidden licence ${r.licence}`);
    assert.match(r.licence, /\b(CC BY|CC0|Public domain|SIL OFL|Bitstream Vera)\b/i, `${r.file}: unexpected licence ${r.licence}`);
    const ccBy = r.licence.match(/\bCC BY (\d+\.\d+)\b/);
    if (ccBy) assert.ok(r.licence.includes(`https://creativecommons.org/licenses/by/${ccBy[1]}/`), `${r.file}: missing CC BY licence URL`);
  }
});

test('the About page has the exact credits', () => {
  const about = text(join(site, 'js/about.js'));
  assert.ok(about.includes(`'${IMDB_CREDIT}'`));
  assert.ok(about.includes(`'${INTRODB_CREDIT}'`));
  assert.ok(about.includes("'This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.'"));
});

test('the fade is defined once, with a plain version for browsers without masks', () => {
  const styles = code.filter((f) => f.endsWith('.css'));
  assert.deepEqual(styles.filter((f) => /mask(-composite|-image)?:/.test(text(f))).map((f) => f.split('/').pop()), ['picture.css']);
  assert.match(text(join(site, 'css/picture.css')), /\.picture::after \{ content: ""[^}]*var\(--fade-to\)[^}]*\}[\s\S]*@supports/);
});

test('the loading screen moves only transform and opacity, with no breathing or growing', () => {
  const src = text(join(site, 'css/loading.css'));
  const frames = [...src.matchAll(/@keyframes [\w-]+ \{((?:[^{}]*\{[^{}]*\})*)/g)].map((m) => m[1]);
  assert.ok(frames.length >= 7);
  assert.ok(!/\b(breathe|rise)\b/.test(src), 'no breathe or rise animation in loading.css');
  for (const body of frames) for (const [, name] of body.matchAll(/([\w-]+):/g)) assert.ok(['transform', 'opacity'].includes(name), name);
});

test('no sentences of our own: the text comes from the data', () => {
  assert.ok(!code.some((f) => f.endsWith('lines.js')));
  assert.ok(CATALOG.every((t) => !('tagline' in t)));
});

test('the TV styles have no text under 28px, and nothing uses :has()', () => {
  for (const name of ['tv.css', 'loading.css', 'player.css']) {
    for (const [line] of text(join(site, 'css', name)).matchAll(/^\.tv[^\n]*font-size: [\d.]+px[^\n]*/gm)) {
      for (const [, size] of line.matchAll(/font-size: ([\d.]+)px/g)) assert.ok(Number(size) >= 28, line);
    }
  }
  for (const file of code.filter((f) => f.endsWith('.css'))) assert.ok(!text(file).includes(':has('), file);
});

test('desktop cards have a fixed size, so more of them fit than on the TV and zoom works', () => {
  const card = Number(text(join(site, 'css/desktop.css')).match(/--card: (\d+)px/)[1]);
  const tv = 1680 / (384 + 30);
  for (const width of [1280, 1366, 1440, 1920]) assert.ok((width - 100) / (card + 14) > tv, String(width));
});

test('only the sample source imports from site/data', () => {
  const data = /from '\.\.\/data\//;
  assert.deepEqual(code.filter((f) => f.endsWith('.js') && data.test(text(f))).map((f) => f.split('/').pop()), ['demo.js']);
});

test('the page itself has no preview bar and no sample codes', () => {
  const html = text(join(site, 'index.html'));
  assert.ok(!html.includes('id="deck"') && !html.includes('deck-bar') && !html.includes('data-code='));
  assert.ok(!html.includes('K7RM4WQ9') && !html.includes('T3XH8DPN'));
});

test('the rule that closes an empty line is stronger than the ones that give the line its height', () => {
  assert.match(text(join(site, 'css/base.css')), /\.stage-text\.has-no-line \.stage-line \{ height: 0; margin: 0; \}/);
  for (const name of ['tv', 'desktop']) {
    for (const [, selector] of text(join(site, `css/${name}.css`)).matchAll(/^([^{}\n]*\.stage-line) \{/gm)) assert.ok((selector.match(/\./g)).length < 3, selector);
  }
});

test('TV: the rows are black before they reach an icon of the menu', () => {
  const css = text(join(site, 'css/tv.css'));
  const px = (rule, name) => Number(css.match(new RegExp(`\\n${rule.replace(/\./g, '\\.')} \\{[^}]*?${name}: ?(?:[^;}]*? )?(\\d+)px`))[1]);
  const icons = 26 + 28 + px('.tv .rail-item .icon', 'width'); // the menu's padding, the item's padding, the icon
  assert.match(css, /\.tv \.rail \{[^}]*padding: 52px 0 52px 26px/);
  assert.match(css, /\.tv \.rail-item \{[^}]*padding: 0 28px/);
  const solid = Number(css.match(/\.rows-window::before \{[^}]*#000 (\d+)px, transparent/)[1]);
  assert.ok(solid >= icons, `${solid} ${icons}`);
});

const styles = ['base', 'tv', 'desktop', 'phone', 'loading', 'more', 'player'].map((name) => [name, text(join(site, `css/${name}.css`))]);

test('selected is filled: no outline anywhere, and black words that win from every other colour', () => {
  for (const [name, css] of styles) for (const [, value] of css.matchAll(/outline(?:-offset)?: ([^;}]+)/g)) assert.equal(value.trim(), 'none', name);
  const base = styles[0][1];
  assert.match(base, /\.tv \.is-focus:not\(\.card\)[^{]*\{ color: #000 !important; \}/);
  assert.match(base, /\.is-focus:not\(\.card\)::before \{[^}]*background: #fff/);
  assert.match(base, /:focus-visible::before \{[^}]*background: #fff/);
  // What only modern browsers understand stands in a rule of its own, or an old TV would drop the whole rule.
  for (const [, selector] of base.matchAll(/^([^{}@\n]+)\{/gm)) if (/:is\(|:focus-visible/.test(selector)) assert.ok(!/\.tv\b/.test(selector), selector);
  assert.ok(!/\.btn-main \{[^}]*#fff/.test(styles[1][1] + styles[2][1]), 'Play is grey until it is selected');
});

test('the selected picture gets one edge straight against it: 5px on the TV, 3px on desktop', () => {
  const width = (name) => Number(styles.find(([n]) => n === name)[1].match(/--white-edge: (\d)px/)[1]) + 1; // and 1px over the picture
  assert.deepEqual([width('tv'), width('desktop')], [5, 3]);
  assert.match(styles[0][1], /\.tv \.card\.is-focus \.face[^{]*\{ box-shadow: 0 0 0 var\(--white-edge\) #fff; \}/);
});

test('desktop: the rows are black before they reach an icon of the menu', () => {
  const css = styles[2][1];
  const px = (rule, name) => Number(css.match(new RegExp(`\\n${rule.replace(/\./g, '\\.')} \\{[^}]*?${name}: ?(\\d+)px`))[1]);
  assert.match(css, /\.desk \.rail \{[^}]*padding: 20px 0 20px 12px/);
  const icons = 12 + Math.max(14 + px('.desk .rail-item .icon', 'width'), 8 + px('.desk .rail-item .avatar', 'width'));
  const [, wide, solid] = css.match(/\.track-box::before \{[^}]*width: (\d+)px;[^}]*#000 (\d+)px, transparent/).map(Number);
  assert.ok(solid >= icons && wide <= 100 - 7, `${solid} ${icons} ${wide}`); // the first card begins at 100, larger when selected
});

test('nothing is left of the couch and the bodies', () => {
  for (const file of code) assert.ok(!/couch-(seat|body|arm|tail|animal|corn)|armLeft|js\/couch\.js/.test(text(file)), file);
});

test('index.html preloads every module the first page needs', () => {
  const html = text(join(site, 'index.html'));
  assert.equal(html, updateIndexHtml(html), 'run: node scripts/preload.mjs');
});

test('phone tabs have no border and stay on one line', () => {
  const css = styles.find(([n]) => n === 'phone')[1];
  const bar = css.match(/^\.tabs \{[^}]+\}/m)[0];
  const tab = css.match(/^\.tab \{[^}]+\}/m)[0];
  assert.ok(!/border/.test(bar), bar);
  assert.match(tab, /white-space: nowrap/);
  assert.ok(!/word-break/.test(tab), tab);
});
