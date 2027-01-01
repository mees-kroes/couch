#!/usr/bin/env node
// Sandboxed build step: turns Couch's read-only site/ into a Chromium 56
// (Tizen 4.0) compatible bundle in t56/ without changing site/.
//
// Produces:
//   t56/index.html     - classic script + single compat stylesheet (all relative paths)
//   t56/js/app.js      - one classic IIFE bundle (chrome56 syntax + polyfills + ES2015 regexes)
//   t56/js/tizen.js    - server-hosted Samsung Tizen AVPlay/abilities/remote/offline runtime (ES5)
//   t56/css/app.css    - combined CSS with Chromium 56 fallbacks
//   t56/assets/        - static assets + static Figtree weights (OFL-1.1)
//   t56/version.json   - copied when present in source site/
//
// Flags:
//   --site <dir>       - source site directory (default /site or ../../web/site)
//   --out <dir>        - output directory (default ./t56)
//   --copy-art         - copy sample art/ directory (ignored when --no-sample is set)
//   --no-sample        - strip demo.js/data/*, omit sample art & unused assets, minify JS & CSS

import fs from 'node:fs';
import path from 'node:path';
import * as acorn from 'acorn';
import * as esbuild from 'esbuild';
import postcss from 'postcss';
import valueParser from 'postcss-value-parser';
import rewritePattern from 'regexpu-core';
import { regionsSnippet } from './polyfills/regions.mjs';

function parseArgs(argv) {
  const args = {
    site: fs.existsSync('/site') ? '/site' : path.resolve(process.cwd(), '../../web/site'),
    out: path.resolve(process.cwd(), 't56'),
    copyArt: false,
    noSample: false,
  };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--site' && argv[i + 1]) args.site = path.resolve(argv[++i]);
    else if (argv[i] === '--out' && argv[i + 1]) args.out = path.resolve(argv[++i]);
    else if (argv[i] === '--copy-art') args.copyArt = true;
    else if (argv[i] === '--no-sample') args.noSample = true;
  }
  if (args.noSample) args.copyArt = false;
  return args;
}

// ---------------------------------------------------------------------------
// 1. JavaScript: rewrite \p{...} regex literals for Chromium 56–63
// ---------------------------------------------------------------------------

function walkAst(node, visit) {
  if (!node || typeof node !== 'object') return;
  visit(node);
  for (const key of Object.keys(node)) {
    if (key === 'loc' || key === 'start' || key === 'end' || key === 'raw') continue;
    const val = node[key];
    if (Array.isArray(val)) {
      for (const item of val) if (item && typeof item.type === 'string') walkAst(item, visit);
    } else if (val && typeof val.type === 'string') {
      walkAst(val, visit);
    }
  }
}

function containsChain(node) {
  let found = false;
  walkAst(node, (n) => { if (n.type === 'ChainExpression') found = true; });
  return found;
}

function preprocessJs(source, filename, options = {}) {
  const base = path.basename(filename);
  const noSample = Boolean(options.noSample);
  let out = source;

  // Packaged shell hosting rewrites (needed before AST parsing so top-level await import()
  // in main.js becomes a static ES import — or is stripped completely under --no-sample).
  if (base === 'main.js') {
    if (noSample) {
      out = out
        .replace(/\bconst\s+isDemo\s*=\s*query\.get\(['"]demo['"]\)\s*===\s*['"]1['"]\s*;/, 'const isDemo = false;')
        .replace(/\bawait\s+import\(['"]\.\/demo\.js['"]\)/g, 'null')
        .replace(/\bif\s*\(\s*isDemo(?:\s*&&\s*deck)?\s*\)/g, 'if (false)')
        .replace(/\bthis\.isDemo\b/g, 'false')
        .replace(/\bapp\.isDemo\b/g, 'false');
      console.log('  [no-sample] stripped demo.js, sample data, and preview-deck branches from bundle');
    } else if (/\bawait\s+import\(['"]\.\/demo\.js['"]\)/.test(out)) {
      out = `import * as __couchDemo from './demo.js';\n${out.replace(/\bawait\s+import\(['"]\.\/demo\.js['"]\)/g, '__couchDemo')}`;
      console.log('  [import] converted dynamic demo.js import to static import for classic IIFE bundle');
    }
    // t56/css/app.css already declares static Figtree 400–700 weights relative to app.css;
    // prevent main.js from registering the variable font over them on Chromium 56.
    out = out.replace(
      /if\s*\(\s*baseUrl\(\)\s*&&\s*typeof\s+FontFace\s*!==\s*['"]undefined['"]\s*&&\s*document\.fonts\?\.add\s*\)/,
      'if (false && baseUrl() && typeof FontFace !== "undefined" && document.fonts?.add)',
    );
    out = out.replace(/new URLSearchParams\(location\.search\)/g, 'new URLSearchParams(window.COUCH_QUERY || location.search)');
  } else if (base === 'dom.js') {
    out = out.replace(/new URLSearchParams\(location\.search\)/g, 'new URLSearchParams(window.COUCH_QUERY || location.search)');
  } else if (base === 'source.js') {
    // Compatibility for older source.js versions that used sameOrigin() instead of apiUrl().
    out = out.replace(
      /const sameOrigin = \(path\) => [^;\n]+;/,
      `const sameOrigin = (path) => (typeof window !== 'undefined' && window.COUCH_BASE ? String(window.COUCH_BASE).replace(/\\/+$/, '') + path : (typeof location !== 'undefined' && location.origin && location.origin !== 'null' ? \`\${location.origin}\${path}\` : path));`,
    );
  }

  const needsRegex = /\\[pP]\{/.test(out);
  const needsChainCheck = out.includes('?.');
  if (!needsRegex && !needsChainCheck) return out;
  const ast = acorn.parse(out, { ecmaVersion: 'latest', sourceType: 'module' });
  const edits = [];
  let regexCount = 0;
  let paramChainCount = 0;

  walkAst(ast, (node) => {
    // 1. Rewrite \p{...} Unicode property regexes for Chromium 56–63.
    if (needsRegex && node.type === 'Literal' && node.regex && /\\[pP]\{/.test(node.regex.pattern)) {
      const rewritten = rewritePattern(node.regex.pattern, node.regex.flags, {
        unicodePropertyEscapes: 'transform',
      });
      edits.push({ start: node.start, end: node.end, text: `/${rewritten}/${node.regex.flags}` });
      regexCount++;
    }
    // 2. Work around esbuild 0.28.2 bug where chained optional calls inside a
    //    default parameter leak inner temp vars (_a5) across arrow scopes.
    if (needsChainCheck && node.type === 'AssignmentPattern' && containsChain(node.right)) {
      const rhs = out.slice(node.right.start, node.right.end);
      edits.push({ start: node.right.start, end: node.right.end, text: `(() => { return (${rhs}); })()` });
      paramChainCount++;
    }
  });
  if (!edits.length) return out;
  // Drop nested edits if an outer edit already wraps them (e.g. regex inside default param)
  edits.sort((a, b) => a.start - b.start || b.end - a.end);
  const nonOverlapping = [];
  for (const e of edits) {
    const prev = nonOverlapping[nonOverlapping.length - 1];
    if (prev && e.start < prev.end) continue;
    nonOverlapping.push(e);
  }
  nonOverlapping.sort((a, b) => b.start - a.start);
  for (const e of nonOverlapping) {
    out = out.slice(0, e.start) + e.text + out.slice(e.end);
  }
  if (regexCount) console.log(`  [regex] rewrote ${regexCount} Unicode property regex(es) in ${base}`);
  if (paramChainCount) console.log(`  [param] wrapped ${paramChainCount} default-param optional chain(s) in ${base}`);
  return out;
}

function compatJsPlugin(options = {}) {
  return {
    name: 'couch-chrome56-js',
    setup(build) {
      build.onLoad({ filter: /\.js$/ }, async (args) => {
        const raw = await fs.promises.readFile(args.path, 'utf8');
        return {
          contents: preprocessJs(raw, args.path, options),
          loader: 'js',
        };
      });
    },
  };
}

// ---------------------------------------------------------------------------
// 2. CSS: PostCSS transform & TV compatibility gate for Chromium 56
// ---------------------------------------------------------------------------

// Convert CSS Color 4 space-separated rgb(r g b / a) -> rgba(r, g, b, a).
function transformColor4(value) {
  if (!/\b(?:rgb|rgba|hsl|hsla)\s*\(/i.test(value)) return value;
  const parsed = valueParser(value);
  parsed.walk((node) => {
    if (node.type !== 'function') return;
    const fn = node.value.toLowerCase();
    if (fn !== 'rgb' && fn !== 'rgba' && fn !== 'hsl' && fn !== 'hsla') return;
    const inner = valueParser.stringify(node.nodes).trim();
    if (inner.includes(',')) return; // already legacy comma syntax
    const slash = inner.split('/');
    const channels = slash[0].trim().split(/\s+/).filter(Boolean);
    if (channels.length !== 3) return;
    const alpha = slash[1] ? slash[1].trim() : null;
    const base = fn.startsWith('hsl') ? 'hsl' : 'rgb';
    node.value = alpha ? `${base}a` : base;
    node.nodes = valueParser(alpha ? `${channels.join(', ')}, ${alpha}` : channels.join(', ')).nodes;
  });
  return parsed.toString();
}

// Replace env(safe-area-inset-*, fallback) with 0px (or its fallback) for Chromium 56–68.
function replaceEnvFallback(value) {
  const parsed = valueParser(value);
  parsed.walk((node) => {
    if (node.type === 'function' && node.value.toLowerCase() === 'env') {
      const parts = valueParser.stringify(node.nodes).split(',');
      const fb = parts.length > 1 ? parts.slice(1).join(',').trim() : '0px';
      node.type = 'word';
      node.value = fb;
      delete node.nodes;
    }
  });
  return parsed.toString();
}

// Replace clamp(a, b, c) -> b, min(a, b) -> a, max(a, b) -> a as a static fallback.
function simplifyMathFallback(value) {
  const parsed = valueParser(value);
  const splitArgs = (nodes) => {
    const groups = [[]];
    for (const n of nodes) {
      if (n.type === 'div' && n.value === ',') groups.push([]);
      else groups[groups.length - 1].push(n);
    }
    return groups.map((g) => valueParser.stringify(g).trim());
  };
  let changed = true;
  let guard = 0;
  while (changed && guard++ < 5) {
    changed = false;
    parsed.walk((node) => {
      if (node.type !== 'function') return;
      const fn = node.value.toLowerCase();
      if (fn !== 'clamp' && fn !== 'min' && fn !== 'max') return;
      const args = splitArgs(node.nodes);
      const pick = fn === 'clamp' ? (args[1] || args[0]) : args[0];
      if (pick) {
        node.type = 'word';
        node.value = pick;
        delete node.nodes;
        changed = true;
      }
    });
  }
  return parsed.toString();
}

// Replace cqw/cqh units with vw/vh for a fallback declaration.
function replaceCqUnits(value) {
  return value.replace(/(\d(?:\.\d+)?)cqw\b/gi, '$1vw').replace(/(\d(?:\.\d+)?)cqh\b/gi, '$1vh');
}

// Expand CSS :is(a, b) selectors into standard comma-separated selectors.
function expandIsSelector(selector) {
  if (!selector.includes(':is(')) return selector;
  const parts = splitTopLevelCommas(selector);
  const expanded = [];
  for (const part of parts) expanded.push(...expandSingleIs(part));
  return expanded.join(', ');
}

function splitTopLevelCommas(str) {
  const out = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (ch === '(') depth++;
    else if (ch === ')') depth = Math.max(0, depth - 1);
    else if (ch === ',' && depth === 0) {
      out.push(str.slice(start, i).trim());
      start = i + 1;
    }
  }
  out.push(str.slice(start).trim());
  return out.filter(Boolean);
}

function expandSingleIs(sel) {
  const idx = sel.indexOf(':is(');
  if (idx === -1) return [sel];
  let depth = 0;
  let end = -1;
  for (let i = idx + 3; i < sel.length; i++) {
    if (sel[i] === '(') depth++;
    else if (sel[i] === ')') {
      depth--;
      if (depth === 0) { end = i; break; }
    }
  }
  if (end === -1) return [sel];
  const prefix = sel.slice(0, idx);
  const inner = sel.slice(idx + 4, end);
  const suffix = sel.slice(end + 1);
  const alts = splitTopLevelCommas(inner);
  const out = [];
  for (const alt of alts) {
    out.push(...expandSingleIs(`${prefix}${alt}${suffix}`));
  }
  return out;
}

// Expand :not(a, b) -> :not(a):not(b) for Chromium <= 87.
function expandNotList(selector) {
  return selector.replace(/:not\(([^()]+)\)/g, (match, inner) => {
    if (!inner.includes(',')) return match;
    return inner.split(',').map((s) => `:not(${s.trim()})`).join('');
  });
}

// The branches of a selector with :focus-within, and the ones without.
function splitByFocusWithin(selector) {
  const branches = splitTopLevelCommas(selector);
  return [branches.filter((s) => s.includes(':focus-within')), branches.filter((s) => !s.includes(':focus-within'))];
}

// The last look at the finished CSS: no rule may be lost on Chromium 56 because one branch of it is too new.
// (:focus-visible is not in the list: every rule with it has a copy with :focus after it.)
function assertNoLostRules(root) {
  const tooNew = /:focus-within|:is\(|:where\(|:has\(|:not\([^)]*,/;
  root.walkRules((rule) => {
    const branches = splitTopLevelCommas(rule.selector);
    const lost = branches.filter((s) => tooNew.test(s));
    if (lost.length && lost.length < branches.length) {
      throw new Error(`Chromium 56 would drop "${rule.selector}" because of "${lost[0]}"`);
    }
  });
}

// Split a CSS shorthand value into top-level space-separated tokens (respecting parens).
function splitTokens(val) {
  const parsed = valueParser(val);
  const tokens = [];
  for (const node of parsed.nodes) {
    if (node.type === 'space') continue;
    tokens.push(valueParser.stringify(node));
  }
  return tokens;
}

// True when a single comma-branch selector can match elements inside .tv (or its ancestors body/#frame/#screen).
function canApplyInTv(branch) {
  const clean = branch.trim();
  if (!clean) return false;
  // Strictly scoped to desktop, phone, or preview deck chrome (never shown on real TV).
  if (/\.(?:desk|phone|has-chrome|deck-bar|deck-views|deck-state|remote|remote-ring|remote-low)\b|#deck\b/.test(clean)) {
    return false;
  }
  return true;
}

// Extract the primary class/id/tag of the rightmost compound selector (e.g. ".tv .face-grid" -> ".face-grid").
function extractTargetKey(branch) {
  const noParens = branch.replace(/:(?:not|is|where)\([^()]*\)/g, '');
  const parts = noParens.trim().split(/[\s>+~]+/).filter(Boolean);
  const last = parts[parts.length - 1] || '';
  const stripped = last.replace(/::?[a-z-]+(?:\([^)]*\))?/gi, '').replace(/\[[^\]]*\]/g, '');
  const classes = stripped.match(/\.[a-z0-9_-]+/gi);
  if (classes && classes.length) return classes[classes.length - 1];
  const ids = stripped.match(/#[a-z0-9_-]+/gi);
  if (ids && ids.length) return ids[ids.length - 1];
  const tag = stripped.match(/^[a-z0-9-]+/i);
  return tag ? tag[0].toLowerCase() : last;
}

// For child/sibling selectors like ".tv .face-grid > *" or ".tv .track.track-virtual > * + *",
// return the parent container's target key (e.g. ".face-grid", ".track").
function extractChildParentKey(branch) {
  const m = branch.match(/^(.+?)\s*>\s*\*(?:\s*\+\s*\*)?\s*$/);
  if (!m) return null;
  return extractTargetKey(m[1]);
}

function isGridLayoutProp(prop) {
  return /^grid-(?:template|auto|column|row|area)/i.test(prop);
}

function isInsideFeatureSupports(rule, featureRegex) {
  let p = rule.parent;
  while (p) {
    if (p.type === 'atrule' && p.name.toLowerCase() === 'supports' && featureRegex.test(p.params) && !/^\s*not\b/i.test(p.params)) {
      return true;
    }
    p = p.parent;
  }
  return false;
}

// Inspect CHROME56_STRUCTURAL_CSS to discover which targets actually have Chromium 56 repairs.
function collectStructuralRepairs(structuralCss) {
  const root = postcss.parse(structuralCss);
  const gridTargets = new Set();
  const aspectTargets = new Set();
  const gapTargets = new Set();

  root.walkRules((rule) => {
    const insideAspectSupports = isInsideFeatureSupports(rule, /aspect-ratio/i);
    const insideGridSupports = isInsideFeatureSupports(rule, /display:\s*grid/i);
    let hasHeightOrPad = false;
    let hasFlexLayout = false;
    let hasMargin = false;
    rule.walkDecls((d) => {
      const p = d.prop.toLowerCase();
      if ((p === 'height' || p === 'padding-top' || p === 'padding-bottom')) hasHeightOrPad = true;
      if (p === 'display' && /flex/i.test(d.value)) hasFlexLayout = true;
      if (p === 'flex-wrap' || p === 'flex' || p === 'width') hasFlexLayout = true;
      if (/^margin(?:-(?:top|right|bottom|left))?$/.test(p)) hasMargin = true;
    });

    for (const branch of splitTopLevelCommas(rule.selector)) {
      const key = extractTargetKey(branch);
      const childParent = extractChildParentKey(branch);
      if (!insideGridSupports && hasFlexLayout && key) gridTargets.add(key);
      if (!insideAspectSupports && hasHeightOrPad && key) aspectTargets.add(key);
      if (!insideGridSupports && hasMargin && childParent) gapTargets.add(childParent);
    }
  });

  return { gridTargets, aspectTargets, gapTargets };
}

// Collect cross-stylesheet flex/grid context for TV-applicable rules before transforming.
function collectSourceLayoutContext(sourceSheets) {
  const flexDirection = new Map([['.country-face', 'column']]); // .country-face always pairs with .ch-face
  const flexWrap = new Map();
  const justifyContent = new Map();
  const gridProps = new Map(); // target -> Set<prop>
  const placeItemsTargets = new Set();

  for (const sheet of sourceSheets) {
    sheet.ast.walkRules((rule) => {
      if (rule.parent && rule.parent.type === 'atrule' && rule.parent.name === 'keyframes') return;
      const expanded = rule.selector.includes(':is(') ? expandIsSelector(rule.selector) : rule.selector;
      const tvBranches = splitTopLevelCommas(expanded).filter(canApplyInTv);
      if (!tvBranches.length) return;

      let dir = null;
      let wrap = null;
      let justify = null;
      let hasPlaceItems = false;
      const foundGridProps = [];
      rule.walkDecls((d) => {
        const p = d.prop.toLowerCase();
        const v = d.value.trim().toLowerCase();
        if (p === 'flex-direction') dir = v;
        if (p === 'flex-wrap') wrap = v;
        if (p === 'justify-content') justify = v;
        if (p === 'place-items') hasPlaceItems = true;
        if (p === 'display' && (v === 'grid' || v === 'inline-grid')) foundGridProps.push('display:grid');
        if (isGridLayoutProp(p)) foundGridProps.push(p);
      });

      for (const b of tvBranches) {
        const key = extractTargetKey(b);
        if (!key) continue;
        if (dir) flexDirection.set(key, dir);
        if (wrap) flexWrap.set(key, wrap);
        if (justify) justifyContent.set(key, justify);
        if (hasPlaceItems) placeItemsTargets.add(key);
        if (foundGridProps.length) {
          if (!gridProps.has(key)) gridProps.set(key, new Set());
          for (const gp of foundGridProps) gridProps.get(key).add(gp);
        }
      }
    });
  }

  return { flexDirection, flexWrap, justifyContent, gridProps, placeItemsTargets };
}

const STATIC_FIGTREE_WEIGHTS = [400, 500, 600, 700];
const STATIC_FIGTREE_CSS = STATIC_FIGTREE_WEIGHTS.map((w) => [
  `@font-face { font-family: Figtree; font-style: normal; font-weight: ${w}; font-display: swap; src: url(../assets/fonts/figtree-latin-ext-${w}-normal.woff2) format("woff2"); unicode-range: U+0100-02FF, U+1E00-1EFF, U+20A0-20CF; }`,
  `@font-face { font-family: Figtree; font-style: normal; font-weight: ${w}; font-display: swap; src: url(../assets/fonts/figtree-latin-${w}-normal.woff2) format("woff2"); unicode-range: U+0000-00FF, U+2000-206F, U+2122, U+2212; }`,
].join('\n')).join('\n');

function transformCss(cssSource, fromPath, layoutCtx) {
  const root = postcss.parse(cssSource, { from: fromPath });

  // 1. Replace variable Figtree @font-face (font-weight: 400 700, unsupported in Chrome 56)
  //    with fixed weights 400, 500, 600, 700 from pinned @fontsource/figtree (OFL-1.1).
  let replacedFigtree = false;
  root.walkAtRules('font-face', (atRule) => {
    let isVariableFigtree = false;
    let family = '';
    atRule.walkDecls((d) => {
      const p = d.prop.toLowerCase();
      if (p === 'font-family') family = d.value.replace(/['"]/g, '').trim();
      if (p === 'font-weight' && d.value.trim().split(/\s+/).length === 2) isVariableFigtree = true;
    });
    if (isVariableFigtree && family.toLowerCase() === 'figtree') {
      if (!replacedFigtree) {
        atRule.before(postcss.parse(STATIC_FIGTREE_CSS));
        replacedFigtree = true;
      }
      atRule.remove();
    } else if (isVariableFigtree) {
      const fallbackFace = atRule.clone();
      fallbackFace.walkDecls('font-weight', (d) => { d.value = '400'; });
      atRule.before(fallbackFace);
    }
  });

  // 2. Chromium 56 matches -webkit-mask-composite: source-in in @supports, disabling
  //    .picture::after, yet fails to paint -webkit-mask: var(--edge), var(--floor).
  //    Restrict the mask branch to standard mask-composite: intersect (Chrome 120+)
  //    so Chromium 56–119 render the plain .picture::after fade cleanly.
  root.walkAtRules('supports', (atRule) => {
    if (/mask-composite:\s*intersect/.test(atRule.params) && /-webkit-mask-composite/.test(atRule.params)) {
      atRule.params = '(mask-composite: intersect)';
    }
  });

  // 3. Mirror @container rules as @media fallbacks
  root.walkAtRules('container', (atRule) => {
    const mediaFallback = postcss.atRule({ name: 'media', params: atRule.params });
    atRule.each((child) => mediaFallback.append(child.clone()));
    atRule.before(mediaFallback);
  });

  // 4. Transform selectors and declarations in every rule
  const extraRules = [];

  root.walkRules((rule) => {
    if (rule.parent && rule.parent.type === 'atrule' && rule.parent.name === 'keyframes') return;

    // Selector transforms: :is() and :not(a, b)
    if (rule.selector.includes(':is(')) {
      rule.selector = expandIsSelector(rule.selector);
    }
    if (/:not\([^)]*,[^)]*\)/.test(rule.selector)) {
      rule.selector = expandNotList(rule.selector);
    }

    // :focus-within came with Chromium 60. One branch with it makes an older engine throw the whole rule away
    // (the words of the TV menu went that way), so those branches get a rule of their own right after this one.
    const [within, without] = splitByFocusWithin(rule.selector);
    if (within.length && without.length) {
      rule.after(rule.clone({ selector: within.join(', ') }));
      rule.selector = without.join(', ');
    }

    const needsFocusFallback = rule.selector.includes(':focus-visible');

    // Inspect rule layout context (inheriting flex-direction / flex-wrap from base.css via layoutCtx)
    const branches = splitTopLevelCommas(rule.selector);
    const firstKey = branches.length ? extractTargetKey(branches[0]) : '';
    let displayVal = '';
    let flexDirection = (layoutCtx && layoutCtx.flexDirection.get(firstKey)) ||
      (/\.(?:country-face)\b/.test(rule.selector) ? 'column' : 'row');
    let flexWrap = (layoutCtx && layoutCtx.flexWrap.get(firstKey)) ||
      (/\.(?:about-buttons|next-buttons)\b/.test(rule.selector) ? 'wrap' : 'nowrap');
    let hasScrollbarWidthNone = false;
    rule.walkDecls((d) => {
      const p = d.prop.toLowerCase();
      if (p === 'display') displayVal = d.value.trim().toLowerCase();
      if (p === 'flex-direction') flexDirection = d.value.trim().toLowerCase();
      if (p === 'flex-wrap') flexWrap = d.value.trim().toLowerCase();
      if (p === 'scrollbar-width' && d.value.trim() === 'none') hasScrollbarWidthNone = true;
    });

    const isGrid = displayVal === 'grid' || displayVal === 'inline-grid';

    // Add ::-webkit-scrollbar companion for scrollbar-width: none
    if (hasScrollbarWidthNone) {
      const webkitSel = splitTopLevelCommas(rule.selector).map((s) => `${s}::-webkit-scrollbar`).join(', ');
      extraRules.push({
        after: rule,
        node: postcss.parse(`${webkitSel} { display: none; }`).first,
      });
    }

    rule.walkDecls((decl) => {
      const prop = decl.prop.toLowerCase();

      // Color 4 space-separated rgb(r g b / a) -> rgba(r, g, b, a)
      const colorFixed = transformColor4(decl.value);
      if (colorFixed !== decl.value) decl.value = colorFixed;

      // inset shorthand -> top/right/bottom/left
      if (prop === 'inset') {
        const t = splitTokens(decl.value);
        const top = t[0];
        const right = t[1] !== undefined ? t[1] : top;
        const bottom = t[2] !== undefined ? t[2] : top;
        const left = t[3] !== undefined ? t[3] : right;
        decl.before(postcss.decl({ prop: 'top', value: top }));
        decl.before(postcss.decl({ prop: 'right', value: right }));
        decl.before(postcss.decl({ prop: 'bottom', value: bottom }));
        decl.before(postcss.decl({ prop: 'left', value: left }));
        decl.remove();
        return;
      }

      // Two-value overflow shorthand -> overflow-x + overflow-y
      if (prop === 'overflow') {
        const parts = decl.value.trim().split(/\s+/);
        if (parts.length === 2) {
          decl.before(postcss.decl({ prop: 'overflow-x', value: parts[0] }));
          decl.before(postcss.decl({ prop: 'overflow-y', value: parts[1] }));
          decl.remove();
          return;
        }
      }

      // 100dvh -> prepend 100vh fallback
      if (/(?:\d|\.)dvh\b/i.test(decl.value)) {
        decl.before(postcss.decl({ prop: decl.prop, value: decl.value.replace(/(\d)dvh\b/gi, '$1vh') }));
      }

      // env(...) -> prepend 0px fallback
      if (/\benv\(/i.test(decl.value)) {
        const fb = replaceEnvFallback(decl.value);
        if (fb !== decl.value) decl.before(postcss.decl({ prop: decl.prop, value: fb }));
      }

      // clamp()/min()/max() and cqw/cqh -> prepend static fallback
      if (/\b(?:clamp|min|max)\(/i.test(decl.value) || /\d(?:cqw|cqh)\b/i.test(decl.value)) {
        const fb = replaceCqUnits(simplifyMathFallback(decl.value));
        if (fb !== decl.value && !/\b(?:clamp|min|max)\(/i.test(fb)) {
          decl.before(postcss.decl({ prop: decl.prop, value: fb }));
        }
      }

      // display: grid -> prepend display: flex fallback for Chromium 56
      if (prop === 'display' && (decl.value.trim() === 'grid' || decl.value.trim() === 'inline-grid')) {
        decl.before(postcss.decl({ prop: 'display', value: decl.value.trim() === 'inline-grid' ? 'inline-flex' : 'flex' }));
      }

      // place-items: center -> prepend align-items / justify-content
      if (prop === 'place-items') {
        const parts = decl.value.trim().split(/\s+/);
        decl.before(postcss.decl({ prop: 'align-items', value: parts[0] }));
        decl.before(postcss.decl({ prop: 'justify-content', value: parts[1] || parts[0] }));
      }

      // Grid gap prefix for Chromium 57–65
      if (isGrid && (prop === 'gap' || prop === 'column-gap' || prop === 'row-gap')) {
        decl.before(postcss.decl({ prop: `grid-${prop}`, value: decl.value }));
      }

      // Flexbox gap -> child margins (and remove gap to prevent double spacing on Chrome 84+)
      if (!isGrid && (prop === 'gap' || prop === 'row-gap' || prop === 'column-gap')) {
        const parts = splitTokens(decl.value);
        const rowGap = prop === 'column-gap' ? null : parts[0];
        const colGap = prop === 'row-gap' ? null : (parts[1] || parts[0]);
        const sels = splitTopLevelCommas(rule.selector);

        if (flexWrap === 'wrap') {
          const childSel = sels.map((s) => `${s} > *`).join(', ');
          const decls = [];
          if (colGap) decls.push(`margin-right: ${colGap};`);
          if (rowGap) decls.push(`margin-bottom: ${rowGap};`);
          if (decls.length) {
            extraRules.push({ after: rule, node: postcss.parse(`${childSel} { ${decls.join(' ')} }`).first });
          }
        } else if (flexDirection === 'column') {
          if (rowGap) {
            const sibSel = sels.map((s) => `${s} > * + *`).join(', ');
            extraRules.push({ after: rule, node: postcss.parse(`${sibSel} { margin-top: ${rowGap}; }`).first });
          }
        } else if (prop === 'row-gap') {
          if (rowGap) {
            const childSel = sels.map((s) => `${s} > *`).join(', ');
            extraRules.push({ after: rule, node: postcss.parse(`${childSel} { margin-bottom: ${rowGap}; }`).first });
          }
        } else {
          if (colGap) {
            const sibSel = sels.map((s) => `${s} > * + *`).join(', ');
            extraRules.push({ after: rule, node: postcss.parse(`${sibSel} { margin-left: ${colGap}; }`).first });
          }
        }
        decl.remove();
      }
    });

    // Duplicate :focus-visible rules with :focus fallback AFTER declaration transforms
    if (needsFocusFallback) {
      const fbRule = rule.clone();
      fbRule.selector = rule.selector.replace(/:focus-visible\b/g, ':focus');
      extraRules.push({ after: rule, node: fbRule });
    }
  });

  // Insert companion rules cleanly after their source rules
  for (let i = extraRules.length - 1; i >= 0; i--) {
    const { after, node } = extraRules[i];
    if (after.parent) after.after(node);
  }

  assertNoLostRules(root);
  return root.toString();
}

// Structural Chromium 56 fallbacks for aspect-ratio, CSS Grid layouts, and cqw units.
// Written to stay faithful to Couch's pure-black 1920x1080 TV layout and work on Chromium 56+.
const CHROME56_STRUCTURAL_CSS = `
/* === Chromium 56 (Tizen 4.0) structural fallbacks === */

/* Do not offset the first sibling after absolute helper layers, or reordered checkmarks in .is-list */
.tv .rail > .rail-back + *, .desk .rail > .rail-back + * { margin-top: 0; }
.glide-fill + * { margin-left: 0 !important; margin-top: 0 !important; }
.is-list .btn > * + * { margin-left: 0; }
/* Rows that place their cards themselves: no margin on top of that, or the first gap is twice as wide. */
.tv .track.track-virtual > * + *, .desk .track.track-virtual > * + *, .phone .track.track-virtual > * + *, .track-virtual-inner > * + * { margin-left: 0; }
.why-head > * { margin-right: 16px; margin-bottom: 16px; }
.why-kv > * { margin-bottom: 4px; }

/* No CSS grid before Chromium 57: the faces eight in a row, by hand. */
.tv .face-grid { flex-wrap: wrap; justify-content: flex-start; width: 1248px; margin-left: 28px; }
.tv .face-grid > * { flex: none; width: 128px; height: 128px; margin: 0 28px 28px 0; }

/* Explicit heights for fixed-width cards so flex cards (.ch-face, .country-face) have a real box
   instead of height:0 + padding-top (which pushed flex children below the card). */
.face:not(.ch-face) { height: 0; padding-top: 56.25%; }
.face > .art { position: absolute; top: 0; left: 0; width: 100%; height: 100%; }
.is-tall .face:not(.ch-face) { padding-top: 150%; }
.tv .track .card .face { height: 216px; padding-top: 0; }
.tv .track .is-tall .face { height: 216px; padding-top: 0; }
.tv .next .face { height: 198px; padding-top: 0; }
.desk .track .card .face, .desk .wall .card .face { height: calc(var(--card) * 9 / 16); padding-top: 0; }
.desk .wall .genre .face { height: 112.5px; padding-top: 0; }
.desk .episode .face { height: 99px; padding-top: 0; }
.desk .next .face { height: 123.75px; padding-top: 0; }
.phone .track .card .face { height: 31.5vw; max-height: 168.75px; padding-top: 0; }
.phone .wall .card .face { height: calc(var(--card) * 9 / 16); padding-top: 0; }
.phone .episode .face { height: 74.25px; padding-top: 0; }
.phone .next .face { height: 72px; padding-top: 0; }
.history-pic { height: 72px; }
.tv .history-pic { height: 118px; }
.phone .history-pic { height: 54px; }
.slide-open { height: 0; padding-top: 100%; }
.slide-open > .slide-art { position: absolute; top: 0; left: 0; width: 100%; height: 100%; }
.media { height: 0; padding-top: 56.25%; }
.hero-empty { height: 0; padding-top: 100%; }
.logo { height: auto; }
.tv .picture { height: 864px; }
.tv.is-pick .picture { height: 1080px; }
.desk .picture { height: 100%; }
.phone .picture { height: 100%; }

/* Keep .picture::after strictly inside .picture's stacking context so it fades .stage-art
   without ever covering .stage-text or .rows-window on Chromium 56. */
.picture { z-index: 0; }
.picture::after { z-index: 1; pointer-events: none; }
.picture-video { opacity: 0; }
.is-trailer .picture-video { opacity: 1; }

/* Container query unit fallbacks for composed card logos (Chrome 105+) */
.tv .composed { --logo-unit: 3.84px; }
.tv .composed .logo { left: 23px; bottom: 23px; }
.tv .composed.has-bar .logo { bottom: 35px; }
.tv .composed .logo-text { left: 23px; right: 77px; bottom: 23px; font-size: 35px; }
.desk .composed { --logo-unit: 2.48px; }
.desk .composed .logo { left: 15px; bottom: 15px; }
.desk .composed.has-bar .logo { bottom: 22px; }
.desk .composed .logo-text { left: 15px; right: 50px; bottom: 15px; font-size: 22px; }
.phone .composed { --logo-unit: 2.2px; }
.phone .composed .logo { left: 13px; bottom: 13px; }
.phone .composed.has-bar .logo { bottom: 20px; }
.phone .composed .logo-text { left: 13px; right: 44px; bottom: 13px; font-size: 20px; }

/* Re-enable aspect-ratio cleanly when the browser supports it */
@supports (aspect-ratio: 16 / 9) {
  .face:not(.ch-face), .is-tall .face:not(.ch-face), .slide-open, .media, .hero-empty { height: auto; padding-top: 0; }
  .tv .track .card .face, .tv .track .is-tall .face, .tv .next .face,
  .desk .track .card .face, .desk .wall .card .face, .desk .wall .genre .face, .desk .episode .face, .desk .next .face,
  .phone .track .card .face, .phone .wall .card .face, .phone .episode .face, .phone .next .face,
  .history-pic, .tv .history-pic, .phone .history-pic { height: auto; max-height: none; }
  .tv .picture, .tv.is-pick .picture { height: auto; }
}

/* Flexbox fallbacks for CSS Grid rules on Chromium 56 (Grid shipped in Chrome 57) */
@supports not (display: grid) {
  body { display: flex; flex-direction: column; }
  #frame { flex: 1 1 auto; width: 100%; height: 100vh; }
  .desk .episodes { display: flex; flex-wrap: wrap; }
  .desk .episodes > .episode { width: 46%; margin: 0 20px 6px 0; }
  .phone .episode { display: flex; flex-wrap: wrap; align-items: center; }
  .phone .episode > .face { width: 132px; flex: none; margin-right: 14px; }
  .phone .episode > .episode-text { flex: 1 1 160px; min-width: 0; }
  .phone .episode > .episode-about { flex: 0 0 100%; margin-top: 8px; }
  .why-kv { display: flex; flex-wrap: wrap; }
  .why-kv dt { flex: 0 0 32%; padding-right: 16px; margin-bottom: 6px; }
  .why-kv dd { flex: 0 0 68%; margin-bottom: 6px; }
  .round, .desk .arrow, .remote button { display: flex; align-items: center; justify-content: center; }
}
`;

function copyDirSync(src, dest) {
  fs.mkdirSync(dest, { recursive: true, mode: 0o755 });
  fs.chmodSync(dest, 0o755);
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const s = path.join(src, entry.name);
    const d = path.join(dest, entry.name);
    if (entry.isDirectory()) copyDirSync(s, d);
    else {
      fs.copyFileSync(s, d);
      fs.chmodSync(d, 0o644);
    }
  }
}

function normalizePermissions(dir) {
  fs.chmodSync(dir, 0o755);
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name);
    if (entry.isDirectory()) normalizePermissions(p);
    else fs.chmodSync(p, 0o644);
  }
}

// ---------------------------------------------------------------------------
// 3. Verify built output & TV CSS safety gate for Chromium 56
// ---------------------------------------------------------------------------

// Fails with a clear message whenever any rule that can apply inside .tv needs
// CSS grid, aspect-ratio, flexbox gap, or :is()/:where() without an active repair.
function checkTvCssCompat(sourceSheets, builtCss, layoutCtx, structuralRepairs) {
  const failures = [];

  for (const sheet of sourceSheets) {
    sheet.ast.walkRules((rule) => {
      if (rule.parent && rule.parent.type === 'atrule' && rule.parent.name === 'keyframes') return;
      if (isInsideFeatureSupports(rule, /display:\s*grid|aspect-ratio/i)) return;

      const rawBranches = splitTopLevelCommas(rule.selector);
      const tvRawBranches = rawBranches.filter((b) => {
        const expanded = b.includes(':is(') ? expandIsSelector(b) : b;
        return splitTopLevelCommas(expanded).some(canApplyInTv);
      });
      if (!tvRawBranches.length) return;

      const line = rule.source && rule.source.start ? rule.source.start.line : 0;
      const loc = `${sheet.href}:${line}`;

      // 1. :where() has no automatic expansion (specificity differs from :is()); reject on TV rules.
      for (const b of tvRawBranches) {
        if (/:where\(/i.test(b)) {
          failures.push(
            `[tv-compat] Unrepaired :where() in TV rule "${b}" (${loc}) — Chromium 56 rejects the entire selector.`,
          );
        }
      }

      // Inspect declarations on this rule.
      let hasExplicitHeight = false;
      let ruleDir = null;
      let ruleWrap = null;
      let ruleJustify = null;
      rule.walkDecls((d) => {
        const p = d.prop.toLowerCase();
        const v = d.value.trim().toLowerCase();
        if (p === 'height' && v !== 'auto') hasExplicitHeight = true;
        if (p === 'flex-direction') ruleDir = v;
        if (p === 'flex-wrap') ruleWrap = v;
        if (p === 'justify-content') ruleJustify = v;
      });

      const expandedTvBranches = tvRawBranches
        .flatMap((b) => splitTopLevelCommas(b.includes(':is(') ? expandIsSelector(b) : b))
        .filter(canApplyInTv);

      rule.walkDecls((decl) => {
        const prop = decl.prop.toLowerCase();
        const val = decl.value.trim().toLowerCase();
        const declLine = decl.source && decl.source.start ? decl.source.start.line : line;
        const declLoc = `${sheet.href}:${declLine}`;

        // 2. CSS Grid in TV-applicable rules
        if ((prop === 'display' && (val === 'grid' || val === 'inline-grid')) || isGridLayoutProp(prop)) {
          for (const branch of expandedTvBranches) {
            const key = extractTargetKey(branch);
            const propsForKey = layoutCtx.gridProps.get(key) || new Set();
            const isSingleCellCentering =
              propsForKey.size === 1 &&
              propsForKey.has('display:grid') &&
              layoutCtx.placeItemsTargets.has(key);
            if (!isSingleCellCentering && !structuralRepairs.gridTargets.has(key)) {
              failures.push(
                `[tv-compat] Unrepaired CSS Grid in TV rule "${branch}" (${declLoc}: ${decl.prop}: ${decl.value}) — Chromium 56 has no CSS Grid; add a flexbox fallback for "${key}" in CHROME56_STRUCTURAL_CSS.`,
              );
            }
          }
        }

        // 3. aspect-ratio in TV-applicable rules
        if (prop === 'aspect-ratio') {
          for (const branch of expandedTvBranches) {
            const key = extractTargetKey(branch);
            if (!hasExplicitHeight && !structuralRepairs.aspectTargets.has(key)) {
              failures.push(
                `[tv-compat] Unrepaired aspect-ratio in TV rule "${branch}" (${declLoc}: aspect-ratio: ${decl.value}) — Chromium 56 ignores aspect-ratio; add an explicit height/padding-top fallback for "${key}" in CHROME56_STRUCTURAL_CSS.`,
              );
            }
          }
        }

        // 4. Flexbox gap edge cases that cannot be safely rewritten to margins
        if (prop === 'gap' || prop === 'row-gap' || prop === 'column-gap') {
          const tokens = splitTokens(decl.value);
          for (const branch of expandedTvBranches) {
            const key = extractTargetKey(branch);
            const isRepairedGrid =
              layoutCtx.gridProps.has(key) &&
              structuralRepairs.gridTargets.has(key) &&
              structuralRepairs.gapTargets.has(key);
            if (isRepairedGrid) continue;
            if (layoutCtx.gridProps.has(key) && !structuralRepairs.gridTargets.has(key)) {
              // Already reported under unrepaired CSS Grid above.
              continue;
            }
            const dir = ruleDir || layoutCtx.flexDirection.get(key) || 'row';
            const wrap = ruleWrap || layoutCtx.flexWrap.get(key) || 'nowrap';
            const justify = ruleJustify || layoutCtx.justifyContent.get(key) || 'flex-start';

            if ((dir === 'row-reverse' || dir === 'column-reverse') && !structuralRepairs.gapTargets.has(key)) {
              failures.push(
                `[tv-compat] Unrepaired flex ${decl.prop} on reversed flex TV rule "${branch}" (${declLoc}: ${decl.prop}: ${decl.value}) — margin-left/top fallback breaks reversed order.`,
              );
            } else if (prop === 'gap' && tokens.length > 1 && tokens[0] !== tokens[1] && wrap !== 'wrap' && !structuralRepairs.gapTargets.has(key)) {
              failures.push(
                `[tv-compat] Unrepaired 2-axis flex gap on non-wrapping TV rule "${branch}" (${declLoc}: gap: ${decl.value}).`,
              );
            } else if (wrap === 'wrap' && /^(?:center|space-between|space-around|space-evenly|flex-end|end)$/.test(justify) && !structuralRepairs.gapTargets.has(key)) {
              failures.push(
                `[tv-compat] Unrepaired flex ${decl.prop} on ${justify}-aligned wrapping TV rule "${branch}" (${declLoc}: ${decl.prop}: ${decl.value}) — child margin-right breaks alignment; add an explicit repair in CHROME56_STRUCTURAL_CSS.`,
              );
            }
          }
        }
      });
    });
  }

  // 5. Post-transform check on the final built CSS: zero unexpanded :is()/:where() or surviving flex gap in TV rules.
  const builtAst = postcss.parse(builtCss);
  builtAst.walkRules((rule) => {
    if (rule.parent && rule.parent.type === 'atrule' && rule.parent.name === 'keyframes') return;
    const tvBranches = splitTopLevelCommas(rule.selector).filter(canApplyInTv);
    if (!tvBranches.length) return;

    for (const branch of tvBranches) {
      if (/:(?:is|where)\(/i.test(branch)) {
        failures.push(
          `[tv-compat] Unrepaired :is()/:where() survived in built TV rule "${branch}".`,
        );
      }
    }

    let isGridRule = false;
    rule.walkDecls((d) => {
      if (d.prop.toLowerCase() === 'display' && /^(?:inline-)?grid$/i.test(d.value.trim())) isGridRule = true;
    });

    rule.walkDecls((decl) => {
      const p = decl.prop.toLowerCase();
      if (p === 'gap' || p === 'row-gap' || p === 'column-gap') {
        for (const branch of tvBranches) {
          const key = extractTargetKey(branch);
          if (!isGridRule || !structuralRepairs.gapTargets.has(key)) {
            failures.push(
              `[tv-compat] Unrepaired ${decl.prop} survived in built TV rule "${branch}" (${decl.prop}: ${decl.value}) — Chromium 56 ignores flexbox gap.`,
            );
          }
        }
      }
    });
  });

  if (failures.length) {
    const unique = [...new Set(failures)];
    throw new Error(`Chromium 56 TV CSS compatibility check failed (${unique.length} issue(s)):\n  ${unique.join('\n  ')}`);
  }
}

function verifyOutput(jsCode, cssCode) {
  // Parse JS as a classic script in ES2017 (Chrome 55+ supports async/await;
  // Chrome 56 rejects ES2018 object spread/rest, \p{}, optional catch, ?., ??, import/export).
  const ast = acorn.parse(jsCode, { ecmaVersion: 2017, sourceType: 'script' });
  let badRegex = 0;
  walkAst(ast, (node) => {
    if (node.type === 'Literal' && node.regex && /\\[pP]\{/.test(node.regex.pattern)) badRegex++;
  });
  if (badRegex > 0) throw new Error(`Built JS still contains ${badRegex} \\p{} regex literal(s)!`);

  // Verify CSS parses cleanly and has zero unrewritten Color 4 rgb(r g b / a), inset, :is(), :where(), :not(a, b)
  const cssAst = postcss.parse(cssCode);
  const cssErrors = [];
  cssAst.walkRules((rule) => {
    if (/:is\(/.test(rule.selector)) cssErrors.push(`Unexpanded :is() in selector: ${rule.selector}`);
    if (/:where\(/.test(rule.selector)) cssErrors.push(`Unexpanded :where() in selector: ${rule.selector}`);
    if (/:not\([^)]*,[^)]*\)/.test(rule.selector)) cssErrors.push(`Unexpanded :not(a,b) in selector: ${rule.selector}`);
    rule.walkDecls((decl) => {
      if (decl.prop === 'inset') cssErrors.push(`Unexpanded inset declaration in ${rule.selector}`);
      if (decl.prop === 'overflow' && decl.value.trim().split(/\s+/).length === 2) {
        cssErrors.push(`Unexpanded two-value overflow in ${rule.selector}`);
      }
      if (/\brgb\([^,)]+\/[^)]+\)/i.test(decl.value)) {
        cssErrors.push(`Unrewritten Color 4 rgb() in ${rule.selector}: ${decl.value}`);
      }
    });
  });
  if (cssErrors.length) {
    throw new Error(`CSS verification failed:\n  ${cssErrors.slice(0, 10).join('\n  ')}`);
  }
}

function minifyCssLossless(cssText) {
  const root = postcss.parse(cssText);
  root.walkComments((c) => c.remove());
  root.walk((node) => {
    node.raws.before = '';
    node.raws.after = '';
    if (node.type === 'decl') {
      node.raws.between = ':';
    } else if (node.type === 'rule') {
      node.raws.between = '';
      node.selector = splitTopLevelCommas(node.selector).join(',');
    } else if (node.type === 'atrule') {
      node.raws.afterName = ' ';
      node.raws.between = '';
    }
  });
  return root.toString();
}

// The languages the site speaks: the JSON files in its lang folder.
function languagesOf(site) {
  return fs.readdirSync(path.join(site, 'lang')).map((file) => file.match(/^([a-z]{2,3}(?:-[A-Za-z0-9]+)*)\.json$/)?.[1]).filter(Boolean).sort();
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const outDir = args.out;
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(outDir, 'js'), { recursive: true });
  fs.mkdirSync(path.join(outDir, 'css'), { recursive: true });

  console.log(`Building Chromium 56 bundle from ${args.site} -> ${outDir}${args.noSample ? ' (--no-sample)' : ''}`);

  // 1. JS bundle via esbuild + compat JS plugin + chrome56 polyfills
  const rawPolyfills = `window.__COUCH_T56_HAS_ART = ${args.copyArt ? 'true' : 'false'};\n` +
    fs.readFileSync(new URL('./polyfills/chrome56.js', import.meta.url), 'utf8') +
    regionsSnippet(languagesOf(args.site));
  const polyfills = args.noSample
    ? (await esbuild.transform(rawPolyfills, { loader: 'js', minify: true, target: ['chrome56'], charset: 'utf8' })).code
    : rawPolyfills;
  const entry = path.join(args.site, 'js', 'main.js');
  const result = await esbuild.build({
    entryPoints: [entry],
    bundle: true,
    minify: args.noSample,
    format: 'iife',
    platform: 'browser',
    target: ['chrome56'],
    charset: 'utf8',
    write: false,
    banner: { js: polyfills },
    footer: { js: '\nif(typeof window!=="undefined"&&typeof window.__couchAppStarted==="function"){window.__couchAppStarted();}\n' },
    plugins: [compatJsPlugin({ noSample: args.noSample })],
    logLevel: 'warning',
  });
  const jsOut = result.outputFiles[0].text;
  fs.writeFileSync(path.join(outDir, 'js', 'app.js'), jsOut, 'utf8');
  // The country names in it are Unicode's: their licence wants its notice next to every copy.
  fs.copyFileSync(new URL('./polyfills/UNICODE-LICENSE.txt', import.meta.url), path.join(outDir, 'js', 'UNICODE-LICENSE.txt'));

  // 1b. Server-hosted Samsung Tizen TV runtime (ES5): AVPlay + abilities + remote keys + offline copy
  const tizenRuntimePath = new URL('./tizen-runtime.js', import.meta.url);
  let tizenOut = fs.readFileSync(tizenRuntimePath, 'utf8');
  if (args.noSample) {
    tizenOut = (await esbuild.transform(tizenOut, {
      loader: 'js',
      minify: true,
      target: ['es5'],
      charset: 'utf8',
    })).code;
  }
  acorn.parse(tizenOut, { ecmaVersion: 5, sourceType: 'script' });
  fs.writeFileSync(path.join(outDir, 'js', 'tizen.js'), tizenOut, 'utf8');

  // 2. CSS bundle with Chromium 56 transforms + strict TV compatibility gate
  const htmlRaw = fs.readFileSync(path.join(args.site, 'index.html'), 'utf8');
  const cssLinks = [...htmlRaw.matchAll(/<link\b[^>]*>/gi)]
    .filter((m) => /\brel=["']stylesheet["']/i.test(m[0]))
    .map((m) => {
      const hm = m[0].match(/\bhref=["']([^"']+)["']/i);
      return hm ? hm[1] : null;
    })
    .filter(Boolean);
  // Also include css/more.css, css/live.css, css/waiting.css if present on disk and not already linked.
  for (const extraCss of ['css/more.css', 'css/live.css', 'css/waiting.css']) {
    if (!cssLinks.includes(extraCss) && fs.existsSync(path.join(args.site, extraCss))) {
      cssLinks.push(extraCss);
    }
  }
  const sourceSheets = cssLinks.map((href) => {
    const filePath = path.join(args.site, href);
    const raw = fs.readFileSync(filePath, 'utf8');
    return { href, filePath, raw, ast: postcss.parse(raw, { from: filePath }) };
  });

  const structuralRepairs = collectStructuralRepairs(CHROME56_STRUCTURAL_CSS);
  const layoutCtx = collectSourceLayoutContext(sourceSheets);

  const cssChunks = [];
  for (const sheet of sourceSheets) {
    cssChunks.push(`/* --- ${sheet.href} --- */\n${transformCss(sheet.raw, sheet.filePath, layoutCtx)}`);
  }
  cssChunks.push(CHROME56_STRUCTURAL_CSS);
  let cssOut = `${cssChunks.join('\n\n')}\n`;

  // Run TV CSS gate BEFORE optional lossless minification so error messages keep clean selectors.
  // Lossless PostCSS minification strips comments/whitespace without dropping Chrome 56 fallback pairs.
  checkTvCssCompat(sourceSheets, cssOut, layoutCtx, structuralRepairs);
  if (args.noSample) {
    cssOut = minifyCssLossless(cssOut);
  }
  fs.writeFileSync(path.join(outDir, 'css', 'app.css'), cssOut, 'utf8');

  // 3. Rewrite index.html: one relative stylesheet + one classic defer script (remove redundant/module-only tags)
  let cssInjected = false;
  let htmlOut = htmlRaw.replace(/<link\b[^>]*rel=["']stylesheet["'][^>]*>\s*/gi, () => {
    if (cssInjected) return '';
    cssInjected = true;
    return '<link rel="stylesheet" href="css/app.css">\n';
  });
  htmlOut = htmlOut.replace(
    /<link\b[^>]*rel=["']preload["'][^>]*figtree-latin\.woff2[^>]*>/i,
    '<link rel="preload" href="assets/fonts/figtree-latin-400-normal.woff2" as="font" type="font/woff2" crossorigin>\n<link rel="preload" href="assets/fonts/figtree-latin-600-normal.woff2" as="font" type="font/woff2" crossorigin>',
  );
  htmlOut = htmlOut.replace(/<link\b[^>]*rel=["']modulepreload["'][^>]*>\s*/gi, '');
  htmlOut = htmlOut.replace(/<link\b[^>]*rel=["'](?:manifest|apple-touch-icon)["'][^>]*>\s*/gi, '');
  htmlOut = htmlOut.replace(/<script\b[^>]*src=["']js\/couch-player\.js["'][^>]*><\/script>\s*/gi, '');
  htmlOut = htmlOut.replace(/<script\b[^>]*\bnomodule\b[^>]*><\/script>\s*/gi, '');
  htmlOut = htmlOut.replace(
    /<script\b[^>]*type=["']module["'][^>]*src=["'][^"']+["'][^>]*><\/script>/i,
    '<script defer src="js/app.js"></script>',
  );
  fs.writeFileSync(path.join(outDir, 'index.html'), htmlOut, 'utf8');

  // 3b. Copy version.json along when present in site/
  const versionSrc = path.join(args.site, 'version.json');
  const hasVersion = fs.existsSync(versionSrc);
  if (hasVersion) {
    fs.copyFileSync(versionSrc, path.join(outDir, 'version.json'));
  }

  // 4. Copy static assets + pinned static Figtree weights (OFL-1.1)
  const assetsSrc = path.join(args.site, 'assets');
  const assetsDest = path.join(outDir, 'assets');
  if (args.noSample) {
    // Only the pictures the finished bundle asks for (and icon.svg for the tab); a new one comes along by itself.
    fs.mkdirSync(assetsDest, { recursive: true, mode: 0o755 });
    const bundle = ['index.html', 'js/app.js', 'css/app.css'].map((f) => fs.readFileSync(path.join(outDir, f), 'utf8')).join('\n');
    const used = new Set(['icon.svg', ...[...bundle.matchAll(/assets\/([\w-]+\.(?:svg|png|jpg|webp))/g)].map((m) => m[1])]);
    for (const f of used) {
      const s = path.join(assetsSrc, f);
      if (!fs.existsSync(s)) throw new Error(`the page asks for assets/${f}, which is not there`);
      fs.copyFileSync(s, path.join(assetsDest, f));
    }
    const oflSrc = path.join(assetsSrc, 'fonts', 'OFL.txt');
    const outFontsDir = path.join(assetsDest, 'fonts');
    fs.mkdirSync(outFontsDir, { recursive: true, mode: 0o755 });
    if (fs.existsSync(oflSrc)) fs.copyFileSync(oflSrc, path.join(outFontsDir, 'OFL.txt'));
  } else if (fs.existsSync(assetsSrc)) {
    copyDirSync(assetsSrc, assetsDest);
  }

  const fontsourceDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), 'node_modules/@fontsource/figtree/files');
  const outFontsDir = path.join(assetsDest, 'fonts');
  fs.mkdirSync(outFontsDir, { recursive: true, mode: 0o755 });
  fs.chmodSync(outFontsDir, 0o755);
  for (const w of STATIC_FIGTREE_WEIGHTS) {
    for (const subset of ['latin', 'latin-ext']) {
      const fname = `figtree-${subset}-${w}-normal.woff2`;
      const destFont = path.join(outFontsDir, fname);
      fs.copyFileSync(path.join(fontsourceDir, fname), destFont);
      fs.chmodSync(destFont, 0o644);
    }
  }
  if (args.copyArt) {
    const artSrc = path.join(args.site, 'art');
    if (fs.existsSync(artSrc)) copyDirSync(artSrc, path.join(outDir, 'art'));
  }

  // 5. Verify built JS (ES2017 classic script, no \p{}) and built CSS, and normalize web-readable perms
  verifyOutput(jsOut, cssOut);
  normalizePermissions(outDir);

  console.log(`  [js]   ${path.basename(outDir)}/js/app.js    (${(jsOut.length / 1024).toFixed(1)} KiB) - verified ES2017 classic script`);
  console.log(`  [js]   ${path.basename(outDir)}/js/tizen.js  (${(tizenOut.length / 1024).toFixed(1)} KiB) - verified ES5 Samsung Tizen runtime`);
  console.log(`  [css]  ${path.basename(outDir)}/css/app.css  (${(cssOut.length / 1024).toFixed(1)} KiB) - verified Chromium 56 transforms & TV gate (${cssLinks.length} sheets)`);
  console.log(`  [html] ${path.basename(outDir)}/index.html${hasVersion ? ' + version.json' : ''}`);
  console.log('Build complete and verified.');
}

main().catch((err) => {
  console.error(err.message || err);
  process.exit(1);
});
