#!/usr/bin/env node
// Scans a Couch web app site/ directory (HTML, JS, CSS) for features that fail
// or degrade on Chromium 56 (Tizen 4.0), 63 (Tizen 5.0), 69 (Tizen 5.5), and
// 76 (Tizen 6.0). Every version claim is read directly from the pinned
// @mdn/browser-compat-data package.

import fs from 'node:fs';
import path from 'node:path';
import * as acorn from 'acorn';
import postcss from 'postcss';
import valueParser from 'postcss-value-parser';

const TARGETS = [
  { version: 56, label: 'Chromium 56 (Tizen 4.0, 2018)' },
  { version: 63, label: 'Chromium 63 (Tizen 5.0, 2019)' },
  { version: 69, label: 'Chromium 69 (Tizen 5.5, 2020)' },
  { version: 76, label: 'Chromium 76 (Tizen 6.0, 2021)' },
];

const BCD_PKG = JSON.parse(
  fs.readFileSync(new URL('./node_modules/@mdn/browser-compat-data/package.json', import.meta.url), 'utf8'),
);
const BCD = JSON.parse(
  fs.readFileSync(new URL('./node_modules/@mdn/browser-compat-data/data.json', import.meta.url), 'utf8'),
);

function parseArgs(argv) {
  const args = { site: fs.existsSync('/site') ? '/site' : path.resolve(process.cwd(), '../../web/site'), json: null };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--site' && argv[i + 1]) args.site = path.resolve(argv[++i]);
    else if (argv[i] === '--json' && argv[i + 1]) args.json = path.resolve(argv[++i]);
  }
  return args;
}

// Look up the unprefixed, non-flagged Chrome version_added from MDN BCD.
function lookupBcd(bcdPath) {
  const entry = bcdPath.split('.').reduce((obj, key) => (obj ? obj[key] : undefined), BCD);
  if (!entry || !entry.__compat) {
    throw new Error(`Missing MDN BCD key: ${bcdPath}`);
  }
  const compat = entry.__compat;
  const raw = compat.support && compat.support.chrome;
  const list = Array.isArray(raw) ? raw : raw ? [raw] : [];
  const unprefixed = list.filter((s) => !s.prefix && !s.flags && !s.alternative_name);
  const parseVer = (v) => (typeof v === 'string' ? Number.parseFloat(v.replace(/^≤/, '')) : v === true ? 1 : Infinity);
  const earliest = unprefixed.sort((a, b) => parseVer(a.version_added) - parseVer(b.version_added))[0] || list[0];
  const fullEntry = unprefixed.find((s) => !s.partial_implementation);
  const versionRaw = earliest ? earliest.version_added : false;
  const versionNum = parseVer(versionRaw);
  const partialEntry = earliest && earliest.partial_implementation ? earliest : null;
  const prefixedEntry = list.find((s) => (s.prefix || s.alternative_name) && !s.flags);
  return {
    bcdPath,
    versionRaw,
    versionNum,
    mdnUrl: compat.mdn_url || compat.spec_url || null,
    partialVersion: partialEntry ? `${partialEntry.version_added} (full: ${fullEntry ? fullEntry.version_added : 'n/a'})` : null,
    prefixedNote: prefixedEntry
      ? `${prefixedEntry.prefix || prefixedEntry.alternative_name} since Chrome ${prefixedEntry.version_added}`
      : null,
  };
}

// Catalog of every compatibility check tied to an exact MDN BCD key.
const RULES = {
  // Modules & HTML
  'html-script-module': {
    category: 'Modules & HTML',
    name: '<script type="module">',
    bcd: 'html.elements.script.type.module',
    severity: 'fatal',
    impact: 'Chromium 56 ignores type="module" completely: the app never starts (blank black screen).',
    buildFix: 'Bundled into one classic IIFE <script defer src="js/app.js">.',
  },
  'html-inert': {
    category: 'Modules & HTML',
    name: 'HTML inert attribute',
    bcd: 'html.global_attributes.inert',
    severity: 'degraded',
    impact: 'Background layers stay focusable/interactive if focus leaks behind overlays or search.',
    buildFix: 'Not polyfilled (TV focus is managed by FocusGrid, so impact is low on TV).',
  },
  'html-img-loading': {
    category: 'Modules & HTML',
    name: '<img loading="lazy">',
    bcd: 'html.elements.img.loading',
    severity: 'harmless',
    impact: 'Attribute ignored on Chromium <= 76; images load eagerly instead of lazily (TV view already disables lazy).',
    buildFix: 'Harmless fallback; no transform needed.',
  },
  'html-img-decoding': {
    category: 'Modules & HTML',
    name: '<img decoding="async">',
    bcd: 'html.elements.img.decoding',
    severity: 'harmless',
    impact: 'Attribute ignored on Chromium 56/63; images decode synchronously on main thread (minor scroll jank risk).',
    buildFix: 'Harmless fallback; no transform needed.',
  },
  'html-enterkeyhint': {
    category: 'Modules & HTML',
    name: 'enterkeyhint attribute',
    bcd: 'html.global_attributes.enterkeyhint',
    severity: 'harmless',
    impact: 'Virtual keyboard action label hint ignored on Chromium <= 76.',
    buildFix: 'Harmless fallback.',
  },
  'html-iframe-allow': {
    category: 'Modules & HTML',
    name: '<iframe allow="..."> (Permissions Policy)',
    bcd: 'html.elements.iframe.allow',
    severity: 'degraded',
    impact: 'Autoplay/encrypted-media feature delegation attribute ignored on Chromium 56; embedded YouTube trailers may fail autoplay.',
    buildFix: 'Cannot be polyfilled in HTML; trailers are optional and already fail gracefully to the backdrop still.',
  },

  // JS Syntax
  'js-import-export': {
    category: 'JS Syntax',
    name: 'ES module import / export syntax',
    bcd: 'javascript.statements.import',
    severity: 'fatal',
    impact: 'SyntaxError in Chromium 56; cannot load ES module graph.',
    buildFix: 'Bundled into one classic IIFE script with esbuild.',
  },
  'js-object-spread': {
    category: 'JS Syntax',
    name: 'Object spread ({ ...obj })',
    bcd: 'javascript.operators.spread.spread_in_object_literals',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56 (Tizen 4.0).',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-object-rest': {
    category: 'JS Syntax',
    name: 'Object rest destructuring ({ a, ...rest })',
    bcd: 'javascript.operators.destructuring.rest_in_objects',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56 (Tizen 4.0).',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-optional-catch': {
    category: 'JS Syntax',
    name: 'Optional catch binding (catch { })',
    bcd: 'javascript.statements.try_catch.optional_catch_binding',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56 and 63.',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-regex-unicode-prop': {
    category: 'JS Syntax',
    name: 'RegExp Unicode property escapes (\\p{...}/u)',
    bcd: 'javascript.regular_expressions.unicode_character_class_escape',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56 and 63 (breaks search diacritic stripping and TV keyboard input).',
    buildFix: 'Rewritten at build time via regexpu-core into ES2015-safe Unicode ranges.',
  },
  'js-optional-chaining': {
    category: 'JS Syntax',
    name: 'Optional chaining (?.)',
    bcd: 'javascript.operators.optional_chaining',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56, 63, 69, and 76 (every Tizen 4–6 TV).',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-nullish-coalescing': {
    category: 'JS Syntax',
    name: 'Nullish coalescing (??)',
    bcd: 'javascript.operators.nullish_coalescing',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium 56, 63, 69, and 76 (every Tizen 4–6 TV).',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-logical-assignment': {
    category: 'JS Syntax',
    name: 'Logical assignment (??=, ||=, &&=)',
    bcd: 'javascript.operators.nullish_coalescing_assignment',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium <= 84.',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },
  'js-class-fields': {
    category: 'JS Syntax',
    name: 'Public/private class fields',
    bcd: 'javascript.classes.public_class_fields',
    severity: 'fatal',
    impact: 'Parse-time SyntaxError on Chromium <= 71 (private fields <= 73).',
    buildFix: 'Downleveled by esbuild --target=chrome56.',
  },

  // JS Built-ins & Web APIs
  'api-string-padstart': {
    category: 'JS & Web APIs',
    name: 'String.prototype.padStart()',
    bcd: 'javascript.builtins.String.padStart',
    severity: 'fatal',
    impact: 'TypeError in Chromium 56 when formatting player clocks and Live TV schedule times.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-array-flat': {
    category: 'JS & Web APIs',
    name: 'Array.prototype.flat()',
    bcd: 'javascript.builtins.Array.flat',
    severity: 'fatal',
    impact: 'TypeError in Chromium 56 and 63 inside dom.js el() — crashes rendering immediately on launch.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-array-flatmap': {
    category: 'JS & Web APIs',
    name: 'Array.prototype.flatMap()',
    bcd: 'javascript.builtins.Array.flatMap',
    severity: 'fatal',
    impact: 'TypeError in Chromium 56 and 63 in live TV, player parts/episodes, file selection, and face animation.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-globalthis': {
    category: 'JS & Web APIs',
    name: 'globalThis',
    bcd: 'javascript.builtins.globalThis',
    severity: 'fatal',
    impact: 'ReferenceError in Chromium 56, 63, and 69 inside motion.js and loading.js.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-object-fromentries': {
    category: 'JS & Web APIs',
    name: 'Object.fromEntries()',
    bcd: 'javascript.builtins.Object.fromEntries',
    severity: 'fatal',
    impact: 'TypeError in Chromium 56, 63, and 69 when reading or saving user settings on startup.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-element-replacechildren': {
    category: 'JS & Web APIs',
    name: 'Element.prototype.replaceChildren()',
    bcd: 'api.Element.replaceChildren',
    severity: 'fatal',
    impact: 'TypeError on Chromium 56, 63, 69, AND 76 on the very first view mount (TvView/DesktopView/PhoneView constructor).',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-img-decode': {
    category: 'JS & Web APIs',
    name: 'HTMLImageElement.prototype.decode()',
    bcd: 'api.HTMLImageElement.decode',
    severity: 'fatal',
    impact: 'TypeError on Chromium 56 and 63 in Stage.commit() — hero backdrop never updates.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js using load/error events.',
  },
  'api-urlsearchparams-record': {
    category: 'JS & Web APIs',
    name: 'new URLSearchParams({ ... }) (object record init)',
    bcd: 'api.URLSearchParams.URLSearchParams.record',
    severity: 'degraded',
    impact: 'Chromium 56 treats an object argument as string "[object Object]=", breaking trailer embed URLs.',
    buildFix: 'Wrapped in compat/polyfills/chrome56.js when object init is unsupported.',
  },
  'api-io-isintersecting': {
    category: 'JS & Web APIs',
    name: 'IntersectionObserverEntry.isIntersecting',
    bcd: 'api.IntersectionObserverEntry.isIntersecting',
    severity: 'degraded',
    impact: 'Undefined in Chromium 56; infinite scroll never loads deeper rows in Desktop/Phone views.',
    buildFix: 'Polyfilled getter on IntersectionObserverEntry.prototype in compat/polyfills/chrome56.js.',
  },
  'api-element-scrollto': {
    category: 'JS & Web APIs',
    name: 'Element.prototype.scrollTo()',
    bcd: 'api.Element.scrollTo',
    severity: 'fatal',
    impact: 'TypeError on Chromium 56 when restoring scroll position or jumping to top in Desktop/Phone views.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-element-scrollby': {
    category: 'JS & Web APIs',
    name: 'Element.prototype.scrollBy()',
    bcd: 'api.Element.scrollBy',
    severity: 'fatal',
    impact: 'TypeError on Chromium 56 when clicking row scroll arrows in Desktop view.',
    buildFix: 'Polyfilled in compat/polyfills/chrome56.js.',
  },
  'api-focus-preventscroll': {
    category: 'JS & Web APIs',
    name: 'HTMLElement.focus({ preventScroll: true })',
    bcd: 'api.HTMLElement.focus.options_preventScroll_parameter',
    severity: 'degraded',
    impact: 'Option ignored on Chromium 56 and 63; focusing off-screen items can force unwanted scroll jumps unless overflow is hidden.',
    buildFix: 'Cannot truly polyfill preventScroll cleanly; TV view keeps overflow:hidden and fixed 1920x1080 container.',
  },
  'api-fullscreen-unprefixed': {
    category: 'JS & Web APIs',
    name: 'Unprefixed Fullscreen API (fullscreenElement / exitFullscreen / requestFullscreen)',
    bcd: 'api.Element.requestFullscreen',
    severity: 'degraded',
    impact: 'Only webkit-prefixed on Chromium 56, 63, and 69; fullscreen toggle is a no-op (not needed on TV, affects Desktop).',
    buildFix: 'Shimmed to webkit* equivalents in compat/polyfills/chrome56.js.',
  },
  'api-csp-event': {
    category: 'JS & Web APIs',
    name: 'Document securitypolicyviolation event',
    bcd: 'api.Document.securitypolicyviolation_event',
    severity: 'harmless',
    impact: 'Event not fired on Chromium 56, 63, or 69; trailer iframe still times out cleanly after 9 s.',
    buildFix: 'Harmless fallback.',
  },
  'api-animation-controls': {
    category: 'JS & Web APIs',
    name: 'Web Animations Animation controls (playState / pause / cancel / currentTime)',
    bcd: 'api.Animation.playState',
    severity: 'degraded',
    impact: 'Element.animate() existed since Chrome 36, but full Animation interface standardized in Chrome 75; SVG <g> WAAPI transforms in face.js can glitch or ignore timing on Chromium 56.',
    buildFix: 'Guarded Element.prototype.animate in compat/polyfills/chrome56.js; motion.js also runs Tizen 4 in light mode.',
  },

  // CSS
  'css-display-grid': {
    category: 'CSS Layout',
    name: 'CSS Grid (display: grid)',
    bcd: 'css.properties.display.grid',
    severity: 'layout-broken',
    impact: 'Completely unsupported on Chromium 56 (Tizen 4.0): body layout (#frame), Live TV channel rows, round icon centering, and episode grids break.',
    buildFix: 'Flexbox fallbacks injected in compat/build.mjs.',
  },
  'css-place-items': {
    category: 'CSS Layout',
    name: 'place-items shorthand',
    bcd: 'css.properties.place-items',
    severity: 'layout-broken',
    impact: 'Unsupported on Chromium 56; icons inside .round buttons and arrows are not centered.',
    buildFix: 'Replaced/augmented with align-items + justify-content in compat/build.mjs.',
  },
  'css-display-contents': {
    category: 'CSS Layout',
    name: 'display: contents',
    bcd: 'css.properties.display.contents',
    severity: 'degraded',
    impact: 'Unsupported on Chromium 56 and 63 (affects preview deck chrome only, not TV app).',
    buildFix: 'Preview-bar only; TV runs with chrome=0.',
  },
  'css-flex-gap': {
    category: 'CSS Layout',
    name: 'Flexbox gap / row-gap / column-gap',
    bcd: 'css.properties.gap.flex_context',
    severity: 'layout-broken',
    impact: 'Ignored on Chromium 56, 63, 69, AND 76: TV cards in rows smash together with 0 px spacing, rail icons touch labels, and action buttons collide.',
    buildFix: 'Rewritten to child margin spacing rules in compat/build.mjs.',
  },
  'css-grid-gap': {
    category: 'CSS Layout',
    name: 'Unprefixed grid gap / column-gap',
    bcd: 'css.properties.column-gap.grid_context',
    severity: 'layout-broken',
    impact: 'Unsupported in Chromium 56 (no Grid at all) and unprefixed only since Chrome 66 (Chrome 57–65 used grid-column-gap).',
    buildFix: 'Covered by flexbox fallback on Chromium 56 + grid-column-gap prefix for 57–65.',
  },
  'css-inset': {
    category: 'CSS Layout',
    name: 'inset logical shorthand',
    bcd: 'css.properties.inset',
    severity: 'layout-broken',
    impact: 'Ignored on Chromium 56, 63, 69, AND 76: #screen, .tv, .stage, .opening, .below, .face-shade, .stage-art, and .picture::after collapse to 0x0 or misposition.',
    buildFix: 'Expanded to top / right / bottom / left in compat/build.mjs.',
  },
  'css-aspect-ratio': {
    category: 'CSS Layout',
    name: 'aspect-ratio property',
    bcd: 'css.properties.aspect-ratio',
    severity: 'layout-broken',
    impact: 'Ignored on Chromium 56, 63, 69, AND 76: .face cards and .picture hero backdrops collapse to 0 px height because children are absolute or unloaded.',
    buildFix: 'Classic padding-top intrinsic-ratio fallback + explicit TV .picture heights in compat/build.mjs.',
  },
  'css-container-type': {
    category: 'CSS Layout',
    name: 'container-type (CSS Container Queries)',
    bcd: 'css.properties.container-type',
    severity: 'layout-broken',
    impact: 'Ignored on Chromium 56, 63, 69, AND 76; combined with cqw/cqh units breaks composed card logos and phone/desktop sizing.',
    buildFix: 'Fallback pixel/percent sizing rules injected in compat/build.mjs.',
  },
  'css-container-units': {
    category: 'CSS Layout',
    name: 'Container query length units (cqw, cqh)',
    bcd: 'css.types.length.container_query_length_units',
    severity: 'layout-broken',
    impact: 'Entire declaration dropped on Chromium 56–76: composed card logos (--logo-unit: 1cqw, left/bottom: 6cqw) lose size and position; desktop --top fails.',
    buildFix: 'Fallback vw/vh declarations plus TV/Desktop/Phone pixel/percent composed-card overrides in compat/build.mjs.',
  },
  'css-at-container': {
    category: 'CSS Layout',
    name: '@container at-rule',
    bcd: 'css.at-rules.container',
    severity: 'degraded',
    impact: 'Ignored on Chromium 56–76 (landscape phone two-column player panel stays single-column).',
    buildFix: 'Mirrored as @media fallback in compat/build.mjs.',
  },
  'css-dvh': {
    category: 'CSS Layout',
    name: 'Dynamic viewport unit (dvh)',
    bcd: 'css.types.length.viewport_percentage_units_dynamic',
    severity: 'layout-broken',
    impact: 'height: 100dvh on #frame is dropped on Chromium 56–76; can collapse #frame height when grid is absent.',
    buildFix: 'Prepended height: 100vh fallback in compat/build.mjs.',
  },
  'css-rgb-space-syntax': {
    category: 'CSS Color & Visual',
    name: 'CSS Color 4 space-separated rgb(r g b / a)',
    bcd: 'css.types.color.rgb.space_separated_parameters',
    severity: 'layout-broken',
    impact: 'Dropped on Chromium 56 and 63: --lift, backdrop fades (--edge/--floor inside @supports (-webkit-mask-composite: source-in)), button fills, and dialog scrims disappear!',
    buildFix: 'Rewritten to legacy rgba(r, g, b, a) in compat/build.mjs.',
  },
  'css-selector-is': {
    category: 'CSS Selectors',
    name: ':is() selector pseudo-class',
    bcd: 'css.selectors.is',
    severity: 'layout-broken',
    impact: 'Entire rule dropped on Chromium 56–76 (desktop/phone focus fills and card focus rings stop working).',
    buildFix: 'Expanded to standard comma-separated selectors in compat/build.mjs.',
  },
  'css-selector-not-list': {
    category: 'CSS Selectors',
    name: ':not() with selector list (:not(a, b))',
    bcd: 'css.selectors.not.selector_list',
    severity: 'degraded',
    impact: 'Entire rule dropped on Chromium 56–76 (desktop rail width collapse rule fails).',
    buildFix: 'Rewritten to chained :not(a):not(b) in compat/build.mjs.',
  },
  'css-focus-visible': {
    category: 'CSS Selectors',
    name: ':focus-visible pseudo-class',
    bcd: 'css.selectors.focus-visible',
    severity: 'degraded',
    impact: 'Rule dropped on Chromium 56–76; keyboard focus indicators disappear in Desktop/Phone views (TV view uses .is-focus class, so TV is unaffected).',
    buildFix: 'Duplicated with :focus fallback in compat/build.mjs.',
  },
  'css-focus-within': {
    category: 'CSS Selectors',
    name: ':focus-within pseudo-class',
    bcd: 'css.selectors.focus-within',
    severity: 'degraded',
    impact: 'Every rule with one such branch is dropped whole on Chromium 56, also the other branches (the words of the TV menu never appeared).',
    buildFix: 'compat/build.mjs gives those branches a rule of their own and stops the build when a mixed rule is left.',
  },
  'css-math-clamp-min-max': {
    category: 'CSS Values',
    name: 'CSS math functions clamp(), min(), max()',
    bcd: 'css.types.clamp',
    severity: 'layout-broken',
    impact: 'Declaration dropped on Chromium 56, 63, 69, AND 76: desktop --top, .picture width, search-input width, and phone hero font sizes break.',
    buildFix: 'Prepended static fallback values in compat/build.mjs.',
  },
  'css-overflow-two-value': {
    category: 'CSS Properties',
    name: 'Two-value overflow shorthand (overflow: hidden auto)',
    bcd: 'css.properties.overflow.multiple_keywords',
    severity: 'layout-broken',
    impact: 'Declaration dropped on Chromium 56 and 63: scrollable Desktop/Phone lists and ask-buttons stop scrolling or clip incorrectly.',
    buildFix: 'Expanded to overflow-x + overflow-y in compat/build.mjs.',
  },
  'css-scrollbar-width': {
    category: 'CSS Properties',
    name: 'scrollbar-width: none',
    bcd: 'css.properties.scrollbar-width',
    severity: 'harmless',
    impact: 'Ignored on Chromium <= 76; scrollbars appear on scrollable containers unless ::-webkit-scrollbar { display: none } is added.',
    buildFix: 'Added ::-webkit-scrollbar { display: none } companion rule in compat/build.mjs.',
  },
  'css-overscroll-behavior': {
    category: 'CSS Properties',
    name: 'overscroll-behavior',
    bcd: 'css.properties.overscroll-behavior',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56 (scroll chaining on phone containers).',
    buildFix: 'Harmless fallback.',
  },
  'css-scroll-behavior': {
    category: 'CSS Properties',
    name: 'scroll-behavior: smooth',
    bcd: 'css.properties.scroll-behavior',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56; horizontal track scroll jumps instantaneously instead of smoothly.',
    buildFix: 'Harmless fallback.',
  },
  'css-scroll-snap': {
    category: 'CSS Properties',
    name: 'CSS Scroll Snap (scroll-snap-type / align / scroll-padding)',
    bcd: 'css.properties.scroll-snap-type',
    severity: 'degraded',
    impact: 'Ignored on Chromium 56 and 63; phone hero swipe does not snap cleanly.',
    buildFix: 'Progressive enhancement; TV view uses transform sliding instead.',
  },
  'css-scroll-snap-stop': {
    category: 'CSS Properties',
    name: 'scroll-snap-stop: always',
    bcd: 'css.properties.scroll-snap-stop',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56, 63, and 69; fast phone hero swipes may skip past a slide.',
    buildFix: 'Progressive enhancement; TV view unaffected.',
  },
  'css-env': {
    category: 'CSS Values',
    name: 'env(safe-area-inset-*)',
    bcd: 'css.types.env',
    severity: 'degraded',
    impact: 'Entire calc(... + env(...)) declaration dropped on Chromium 56 and 63 (phone safe-area padding & loading-back position).',
    buildFix: 'Prepended fallback declaration with env(...) replaced by 0px in compat/build.mjs.',
  },
  'css-color-scheme': {
    category: 'CSS Properties',
    name: 'color-scheme: dark',
    bcd: 'css.properties.color-scheme',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56–76; native controls (select/range) use light system defaults unless styled.',
    buildFix: 'Harmless fallback.',
  },
  'css-accent-color': {
    category: 'CSS Properties',
    name: 'accent-color',
    bcd: 'css.properties.accent-color',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56–76 (desktop volume slider keeps default browser blue).',
    buildFix: 'Harmless fallback.',
  },
  'css-text-wrap-pretty': {
    category: 'CSS Properties',
    name: 'text-wrap: pretty',
    bcd: 'css.properties.text-wrap.pretty',
    severity: 'harmless',
    impact: 'Ignored on Chromium 56–76; normal line wrapping still works.',
    buildFix: 'Harmless fallback.',
  },
  'css-font-display': {
    category: 'CSS Fonts',
    name: '@font-face font-display: swap',
    bcd: 'css.at-rules.font-face.font-display',
    severity: 'harmless',
    impact: 'Descriptor ignored on Chromium 56; browser uses default 3 s block period.',
    buildFix: 'Harmless fallback.',
  },
  'css-variable-font-weight': {
    category: 'CSS Fonts',
    name: 'Variable font weight range (@font-face font-weight: 400 700)',
    bcd: 'css.properties.font-weight.number',
    severity: 'degraded',
    impact: 'Chromium 56 does not support variable fonts or two-value @font-face font-weight ranges: Figtree fails to load or renders only one weight, falling back to system sans-serif.',
    buildFix: 'Emits single-value font-weight fallback @font-face rules in compat/build.mjs; static 400/600/700 woff2 files are recommended in site/ for Tizen 4.',
  },
  'css-prefers-reduced-motion': {
    category: 'CSS Media Queries',
    name: '@media (prefers-reduced-motion: reduce)',
    bcd: 'css.at-rules.media.prefers-reduced-motion',
    severity: 'harmless',
    impact: 'Media query never matches on Chromium 56, 63, or 69 (Tizen 4–5.5 TVs have no OS reduced-motion setting anyway, and motion.js runs Tizen 4 in light mode).',
    buildFix: 'Harmless fallback.',
  },
  'css-mask-composite': {
    category: 'CSS Color & Visual',
    name: 'Unprefixed mask / mask-composite',
    bcd: 'css.properties.mask-composite',
    severity: 'harmless',
    impact: 'Unprefixed mask-composite is Chrome 120+, so Chromium 56–76 uses -webkit-mask-composite: source-in (supported since Chrome 1) — BUT on Chromium 56/63 that @supports branch fails unless rgb(0 0 0 / a) inside it is converted to rgba().',
    buildFix: 'Rewriting rgb(r g b / a) -> rgba() fixes the -webkit-mask path on Chromium 56 and 63.',
  },
};

function walkFiles(dir, ext) {
  const out = [];
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkFiles(full, ext));
    else if (entry.name.endsWith(ext)) out.push(full);
  }
  return out.sort();
}

function walkAst(node, visit, parent = null) {
  if (!node || typeof node !== 'object') return;
  visit(node, parent);
  for (const key of Object.keys(node)) {
    if (key === 'loc' || key === 'start' || key === 'end' || key === 'raw') continue;
    const val = node[key];
    if (Array.isArray(val)) {
      for (const item of val) if (item && typeof item.type === 'string') walkAst(item, visit, node);
    } else if (val && typeof val.type === 'string') {
      walkAst(val, visit, node);
    }
  }
}

function record(hits, ruleId, relFile, line, detail = '') {
  if (!hits.has(ruleId)) hits.set(ruleId, []);
  hits.get(ruleId).push({ file: relFile, line, detail });
}

function scanHtml(siteDir, hits) {
  const htmlPath = path.join(siteDir, 'index.html');
  if (!fs.existsSync(htmlPath)) return;
  const lines = fs.readFileSync(htmlPath, 'utf8').split('\n');
  lines.forEach((line, idx) => {
    if (/<script\b[^>]*type=["']module["']/i.test(line)) {
      record(hits, 'html-script-module', 'index.html', idx + 1, line.trim());
    }
  });
}

function scanJs(siteDir, hits) {
  const jsFiles = [
    ...walkFiles(path.join(siteDir, 'js'), '.js'),
    ...walkFiles(path.join(siteDir, 'data'), '.js'),
    ...walkFiles(path.join(siteDir, 'lang'), '.js'),
  ];
  for (const full of jsFiles) {
    const rel = path.relative(siteDir, full);
    const src = fs.readFileSync(full, 'utf8');
    let ast;
    try {
      ast = acorn.parse(src, { ecmaVersion: 'latest', sourceType: 'module', locations: true });
    } catch (err) {
      console.error(`Failed to parse ${rel}: ${err.message}`);
      continue;
    }

    walkAst(ast, (node, parent) => {
      const line = node.loc ? node.loc.start.line : 0;

      // Syntax
      if (node.type === 'ImportDeclaration' || node.type === 'ExportNamedDeclaration' || node.type === 'ExportDefaultDeclaration' || node.type === 'ExportAllDeclaration') {
        record(hits, 'js-import-export', rel, line);
      }
      if (node.type === 'SpreadElement' && parent && parent.type === 'ObjectExpression') {
        record(hits, 'js-object-spread', rel, line);
      }
      if (node.type === 'RestElement' && parent && parent.type === 'ObjectPattern') {
        record(hits, 'js-object-rest', rel, line);
      }
      if (node.type === 'CatchClause' && node.param === null) {
        record(hits, 'js-optional-catch', rel, line);
      }
      if (node.type === 'Literal' && node.regex && /\\[pP]\{/.test(node.regex.pattern)) {
        record(hits, 'js-regex-unicode-prop', rel, line, `/${node.regex.pattern}/${node.regex.flags}`);
      }
      if (node.type === 'ChainExpression') {
        record(hits, 'js-optional-chaining', rel, line);
      }
      if (node.type === 'LogicalExpression' && node.operator === '??') {
        record(hits, 'js-nullish-coalescing', rel, line);
      }
      if (node.type === 'AssignmentExpression' && ['??=', '||=', '&&='].includes(node.operator)) {
        record(hits, 'js-logical-assignment', rel, line, node.operator);
      }
      if (node.type === 'PropertyDefinition' || node.type === 'PrivateIdentifier') {
        record(hits, 'js-class-fields', rel, line);
      }

      // Identifiers & APIs
      if (node.type === 'Identifier' && node.name === 'globalThis') {
        record(hits, 'api-globalthis', rel, line);
      }

      if (node.type === 'NewExpression' && node.callee.type === 'Identifier' && node.callee.name === 'URLSearchParams') {
        if (node.arguments[0] && node.arguments[0].type === 'ObjectExpression') {
          record(hits, 'api-urlsearchparams-record', rel, line);
        }
      }

      if (node.type === 'MemberExpression' && !node.computed && node.property.type === 'Identifier') {
        const prop = node.property.name;
        const objName = node.object.type === 'Identifier' ? node.object.name : null;

        if (objName === 'Object' && prop === 'fromEntries') record(hits, 'api-object-fromentries', rel, line);
        if (prop === 'flat' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-array-flat', rel, line);
        if (prop === 'flatMap' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-array-flatmap', rel, line);
        if (prop === 'padStart' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-string-padstart', rel, line);
        if (prop === 'replaceChildren' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-element-replacechildren', rel, line);
        if (prop === 'decode' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-img-decode', rel, line);
        if (prop === 'isIntersecting') record(hits, 'api-io-isintersecting', rel, line);
        if (prop === 'scrollTo' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-element-scrollto', rel, line);
        if (prop === 'scrollBy' && parent && parent.type === 'CallExpression' && parent.callee === node) record(hits, 'api-element-scrollby', rel, line);
        if (prop === 'fullscreenElement' || prop === 'exitFullscreen' || prop === 'requestFullscreen') {
          record(hits, 'api-fullscreen-unprefixed', rel, line, prop);
        }
        if (prop === 'focus' && parent && parent.type === 'CallExpression' && parent.callee === node && parent.arguments.length > 0) {
          record(hits, 'api-focus-preventscroll', rel, line);
        }
        if (['playState', 'currentTime'].includes(prop) && objName && /anim/i.test(objName)) {
          record(hits, 'api-animation-controls', rel, line, prop);
        }
        if (prop === 'cancel' && parent && parent.type === 'CallExpression' && parent.callee === node && ((objName && /anim/i.test(objName)) || (node.object.type === 'MemberExpression' && node.object.property?.name === 'anim'))) {
          record(hits, 'api-animation-controls', rel, line, 'animation.cancel()');
        }
      }

      // HTML attributes created dynamically via el(...) / setAttribute(...)
      if (node.type === 'Property' && !node.computed) {
        const k = node.key.type === 'Identifier' ? node.key.name : node.key.type === 'Literal' ? node.key.value : null;
        if (k === 'inert') record(hits, 'html-inert', rel, line);
        if (k === 'loading' && node.value.type !== 'Identifier') record(hits, 'html-img-loading', rel, line);
        if (k === 'decoding') record(hits, 'html-img-decoding', rel, line);
        if (k === 'enterkeyhint') record(hits, 'html-enterkeyhint', rel, line);
        if (k === 'allow' && node.value.type === 'Literal' && /autoplay|encrypted-media/.test(String(node.value.value))) {
          record(hits, 'html-iframe-allow', rel, line);
        }
      }
      if (node.type === 'CallExpression' && node.callee.type === 'MemberExpression' && node.callee.property?.name === 'setAttribute') {
        const arg0 = node.arguments[0];
        if (arg0 && arg0.type === 'Literal' && arg0.value === 'inert') record(hits, 'html-inert', rel, line);
      }
      if (node.type === 'CallExpression' && node.callee.type === 'MemberExpression' && node.callee.property?.name === 'addEventListener') {
        const arg0 = node.arguments[0];
        if (arg0 && arg0.type === 'Literal' && arg0.value === 'securitypolicyviolation') {
          record(hits, 'api-csp-event', rel, line);
        }
      }
    });
  }
}

function scanCss(siteDir, hits) {
  const cssFiles = walkFiles(path.join(siteDir, 'css'), '.css');
  for (const full of cssFiles) {
    const rel = path.relative(siteDir, full);
    const src = fs.readFileSync(full, 'utf8');
    const root = postcss.parse(src, { from: full });

    root.walkAtRules((atRule) => {
      const line = atRule.source?.start?.line || 0;
      if (atRule.name === 'container') record(hits, 'css-at-container', rel, line, `@container ${atRule.params}`);
      if (atRule.name === 'media' && /prefers-reduced-motion/.test(atRule.params)) {
        record(hits, 'css-prefers-reduced-motion', rel, line, atRule.params);
      }
    });

    root.walkRules((rule) => {
      const line = rule.source?.start?.line || 0;
      const sel = rule.selector;
      if (/:is\(/.test(sel)) record(hits, 'css-selector-is', rel, line, sel);
      if (/:not\([^)]*,[^)]*\)/.test(sel)) record(hits, 'css-selector-not-list', rel, line, sel);
      if (/:focus-visible\b/.test(sel)) record(hits, 'css-focus-visible', rel, line, sel);
      if (/:focus-within\b/.test(sel)) record(hits, 'css-focus-within', rel, line, sel);

      // Determine whether this rule explicitly sets display: grid
      let isGridRule = false;
      rule.walkDecls('display', (d) => {
        if (/^(inline-)?grid$/.test(d.value.trim())) isGridRule = true;
      });

      rule.walkDecls((decl) => {
        const dLine = decl.source?.start?.line || line;
        const prop = decl.prop.toLowerCase();
        const val = decl.value;

        if (prop === 'display' && /^(inline-)?grid$/.test(val.trim())) record(hits, 'css-display-grid', rel, dLine, `${sel} { display: ${val} }`);
        if (prop === 'display' && val.trim() === 'contents') record(hits, 'css-display-contents', rel, dLine, sel);
        if (prop === 'place-items') record(hits, 'css-place-items', rel, dLine, `${prop}: ${val}`);
        if (prop === 'gap' || prop === 'row-gap' || prop === 'column-gap') {
          record(hits, isGridRule ? 'css-grid-gap' : 'css-flex-gap', rel, dLine, `${sel} { ${prop}: ${val} }`);
        }
        if (prop === 'inset') record(hits, 'css-inset', rel, dLine, `${prop}: ${val}`);
        if (prop === 'aspect-ratio') record(hits, 'css-aspect-ratio', rel, dLine, `${prop}: ${val}`);
        if (prop === 'container-type') record(hits, 'css-container-type', rel, dLine, `${prop}: ${val}`);
        if (prop === 'scrollbar-width') record(hits, 'css-scrollbar-width', rel, dLine);
        if (prop === 'overscroll-behavior') record(hits, 'css-overscroll-behavior', rel, dLine);
        if (prop === 'scroll-behavior') record(hits, 'css-scroll-behavior', rel, dLine);
        if (prop === 'scroll-snap-stop') record(hits, 'css-scroll-snap-stop', rel, dLine, `${prop}: ${val}`);
        else if (/^scroll-(snap|padding)/.test(prop)) record(hits, 'css-scroll-snap', rel, dLine, `${prop}: ${val}`);
        if (prop === 'color-scheme') record(hits, 'css-color-scheme', rel, dLine);
        if (prop === 'accent-color') record(hits, 'css-accent-color', rel, dLine);
        if (prop === 'text-wrap' && /pretty|balance/.test(val)) record(hits, 'css-text-wrap-pretty', rel, dLine, `${prop}: ${val}`);
        if (prop === 'mask-composite') record(hits, 'css-mask-composite', rel, dLine, `${prop}: ${val}`);
        if (prop === 'overflow' && val.trim().split(/\s+/).length >= 2) {
          record(hits, 'css-overflow-two-value', rel, dLine, `${prop}: ${val}`);
        }

        // Value-level checks via postcss-value-parser
        const parsed = valueParser(val);
        parsed.walk((vnode) => {
          if (vnode.type === 'word') {
            if (/[0-9.](cq[whib]|cqmin|cqmax)\b/i.test(vnode.value)) record(hits, 'css-container-units', rel, dLine, `${prop}: ${val}`);
            if (/[0-9.]d(vh|vw|vi|vb|vmin|vmax)\b/i.test(vnode.value)) record(hits, 'css-dvh', rel, dLine, `${prop}: ${val}`);
          }
          if (vnode.type === 'function') {
            const fn = vnode.value.toLowerCase();
            if (fn === 'rgb' || fn === 'rgba' || fn === 'hsl' || fn === 'hsla') {
              const inner = valueParser.stringify(vnode.nodes);
              if (inner.includes('/') || (!inner.includes(',') && inner.trim().split(/\s+/).length >= 3)) {
                record(hits, 'css-rgb-space-syntax', rel, dLine, `${fn}(${inner})`);
              }
            }
            if (fn === 'clamp' || fn === 'min' || fn === 'max') {
              record(hits, 'css-math-clamp-min-max', rel, dLine, `${fn}(...)`);
            }
            if (fn === 'env') {
              record(hits, 'css-env', rel, dLine, `env(${valueParser.stringify(vnode.nodes)})`);
            }
          }
        });
      });
    });

    // @font-face checks
    root.walkAtRules('font-face', (atRule) => {
      atRule.walkDecls((decl) => {
        const dLine = decl.source?.start?.line || 0;
        const prop = decl.prop.toLowerCase();
        if (prop === 'font-display') record(hits, 'css-font-display', rel, dLine, `${prop}: ${decl.value}`);
        if (prop === 'font-weight' && decl.value.trim().split(/\s+/).length === 2) {
          record(hits, 'css-variable-font-weight', rel, dLine, `${prop}: ${decl.value}`);
        }
      });
    });
  }
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  const hits = new Map();
  scanHtml(args.site, hits);
  scanJs(args.site, hits);
  scanCss(args.site, hits);

  const findings = [];
  for (const [id, occurrences] of hits.entries()) {
    const rule = RULES[id];
    const bcd = lookupBcd(rule.bcd);
    const brokenOn = TARGETS.filter((t) => bcd.versionNum > t.version).map((t) => t.version);
    if (brokenOn.length === 0) continue; // works on all 4 target Chromium versions
    findings.push({
      id,
      category: rule.category,
      name: rule.name,
      severity: rule.severity,
      bcdKey: bcd.bcdPath,
      chromeAdded: bcd.versionRaw,
      chromeAddedNum: bcd.versionNum,
      mdnUrl: bcd.mdnUrl,
      prefixedNote: bcd.prefixedNote,
      partialVersion: bcd.partialVersion,
      brokenOn,
      count: occurrences.length,
      files: [...new Set(occurrences.map((o) => o.file))],
      samples: occurrences.slice(0, 5),
      impact: rule.impact,
      buildFix: rule.buildFix,
    });
  }

  findings.sort((a, b) => {
    const catOrder = ['Modules & HTML', 'JS Syntax', 'JS & Web APIs', 'CSS Layout', 'CSS Color & Visual', 'CSS Selectors', 'CSS Values', 'CSS Properties', 'CSS Fonts', 'CSS Media Queries'];
    const diff = catOrder.indexOf(a.category) - catOrder.indexOf(b.category);
    if (diff !== 0) return diff;
    return a.chromeAddedNum - b.chromeAddedNum || a.name.localeCompare(b.name);
  });

  const summary = {
    source: `@mdn/browser-compat-data@${BCD_PKG.version}`,
    siteScanned: args.site,
    targets: TARGETS,
    totalsByTarget: Object.fromEntries(
      TARGETS.map((t) => [
        `chrome${t.version}`,
        {
          total: findings.filter((f) => f.brokenOn.includes(t.version)).length,
          fatal: findings.filter((f) => f.brokenOn.includes(t.version) && f.severity === 'fatal').length,
          layoutBroken: findings.filter((f) => f.brokenOn.includes(t.version) && f.severity === 'layout-broken').length,
          degraded: findings.filter((f) => f.brokenOn.includes(t.version) && f.severity === 'degraded').length,
          harmless: findings.filter((f) => f.brokenOn.includes(t.version) && f.severity === 'harmless').length,
        },
      ]),
    ),
    findings,
  };

  if (args.json) {
    fs.writeFileSync(args.json, `${JSON.stringify(summary, null, 2)}\n`, 'utf8');
  }

  console.log(`Couch Compatibility Audit (verified against ${summary.source})`);
  console.log('='.repeat(74));
  for (const t of TARGETS) {
    const s = summary.totalsByTarget[`chrome${t.version}`];
    console.log(
      `${t.label.padEnd(32)} total=${String(s.total).padStart(2)}  fatal=${s.fatal}  layout=${s.layoutBroken}  degraded=${s.degraded}  harmless=${s.harmless}`,
    );
  }
  console.log('');

  let lastCat = null;
  for (const f of findings) {
    if (f.category !== lastCat) {
      lastCat = f.category;
      console.log(`--- ${lastCat} ---`);
    }
    const cols = TARGETS.map((t) => (f.brokenOn.includes(t.version) ? `M${t.version}:NO` : `M${t.version}:ok`)).join(' ');
    console.log(`[${f.severity.toUpperCase().padEnd(13)}] ${f.name}`);
    console.log(`  BCD: ${f.bcdKey} -> Chrome ${f.chromeAdded}${f.prefixedNote ? ` (${f.prefixedNote})` : ''}`);
    console.log(`  Matrix: ${cols} | ${f.count} hit(s) in ${f.files.slice(0, 4).join(', ')}${f.files.length > 4 ? ` (+${f.files.length - 4})` : ''}`);
  }
}

main();
