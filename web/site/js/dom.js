// DOM helpers. Text always goes in as text nodes.
import { artOf } from './art.js';
import { deviceAbilities, downloadInShell, safePlayUrl } from './bridge.js';
import { chartLabel, costLine, episode, formatDayMonth, genreLine, leftLabel, playRoute, playTarget, ratingOf } from './library.js';
import { decimal, tr } from './language.js';
import { fadeIn, isNone, isTizen4, leave, riseIn } from './motion.js';
import { assetUrl, baseUrl, source } from './source.js';
import { store } from './store.js';

const LOGO_TONE_KEY = 'couch-logo-tone';
const LOGO_TONE_MAX = 600;
const LOGO_WIDE_RATIO = 2.6;
const LOGO_FILLED_MIN = 0.96; // a logo that can be seen through in more places than this has a shape of its own
const DOWNLOAD_POLL_MS = 750;
const DOWNLOAD_HANDOFF_MS = 2500;
let logoTones = null;
let toneSaveTimer = null;
const logoWide = new Map();

function readLogoTones() {
  if (logoTones) return logoTones;
  logoTones = new Map();
  try {
    const raw = JSON.parse(localStorage.getItem(LOGO_TONE_KEY));
    if (raw && typeof raw === 'object') {
      for (const [k, v] of Object.entries(raw)) if (v === 'light' || v === 'dark' || v === 'free') logoTones.set(k, v);
    }
  } catch { /* ignore */ }
  return logoTones;
}

function keepLogoTone(key, tone) {
  const map = readLogoTones();
  map.set(key, tone);
  while (map.size > LOGO_TONE_MAX) map.delete(map.keys().next().value);
  clearTimeout(toneSaveTimer);
  toneSaveTimer = setTimeout(() => {
    try { localStorage.setItem(LOGO_TONE_KEY, JSON.stringify(Object.fromEntries(map))); } catch { /* ignore */ }
  }, 500);
}

export function logoToneOf(key) {
  return key ? (readLogoTones().get(key) ?? null) : null;
}

export function resetLogoToneCache() {
  logoTones = null;
  logoWide.clear();
  clearTimeout(toneSaveTimer);
}

export function clearLogoToneCache() {
  resetLogoToneCache();
  try { localStorage.removeItem?.(LOGO_TONE_KEY); } catch { /* ignore */ }
}

const paintLogoTone = (tile, tone) => {
  tile?.classList?.toggle('is-light', tone === 'light');
  tile?.classList?.toggle('is-free', tone === 'free');
};

// Decides once per channel logo how it stands on black, and remembers the result: 'light' = too dark to be read,
// so it gets a light tile; 'free' = cut out, it has a shape of its own; 'dark' = a filled square, its corners are rounded.
export function judgeLogoTone(img, key, tile) {
  if (!key) return null;
  const cached = logoToneOf(key);
  if (cached) {
    paintLogoTone(tile, cached);
    return cached;
  }
  if (!img || !img.naturalWidth || !img.naturalHeight || typeof document === 'undefined') return null;
  let canvas;
  let ctx;
  try {
    canvas = document.createElement('canvas');
    canvas.width = 24;
    canvas.height = 24;
    ctx = canvas.getContext?.('2d');
    if (!ctx) return null;
    ctx.clearRect(0, 0, 24, 24);
    ctx.drawImage(img, 0, 0, 24, 24);
    const { data } = ctx.getImageData(0, 0, 24, 24);
    let visible = 0;
    let lumSum = 0;
    let bright = 0;
    for (let i = 0; i < data.length; i += 4) {
      const a = data[i + 3];
      if (a < 48) continue;
      const lum = (0.2126 * data[i] + 0.7152 * data[i + 1] + 0.0722 * data[i + 2]) / 255;
      visible += 1;
      lumSum += lum;
      if (lum >= 0.45) bright += 1;
    }
    if (!visible) return null;
    const isTooDark = (lumSum / visible) < 0.28 && (bright / visible) < 0.2;
    const isCutOut = visible < (data.length / 4) * LOGO_FILLED_MIN;
    const tone = isTooDark ? 'light' : isCutOut ? 'free' : 'dark';
    keepLogoTone(key, tone);
    paintLogoTone(tile, tone);
    return tone;
  } catch {
    return null;
  }
}

// Marks an image loaded once its bytes arrive (or right away when cached) so loading cards stay a flat dark surface with no border.
export function watchLoad(img, { onError = null, onLoad = null } = {}) {
  const handleLoad = () => {
    if (img.hasAttribute('src')) {
      img.classList.add('is-loaded');
      onLoad?.();
    }
  };
  img.addEventListener('load', handleLoad);
  img.addEventListener('error', () => {
    img.classList.remove('is-loaded');
    onError?.();
  });
  if (img.hasAttribute('src') && img.complete && img.naturalWidth > 0) handleLoad();
  return img;
}

export function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === null || value === undefined || value === false) continue;
    if (key === 'class') node.className = value;
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? '' : value);
  }
  node.append(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
  return node;
}

const PATHS = {
  search: ['M10.5 4a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13z', 'M15.5 15.5 21 21'],
  home: ['M4 11 12 4l8 7v9h-5.5v-6h-5v6H4z'],
  live: ['M12 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z', 'M8 8a5.7 5.7 0 0 0 0 8M16 8a5.7 5.7 0 0 1 0 8M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14'],
  saved: ['M6 4h12v16l-6-4.5L6 20z'],
  history: ['M12 7.5v4.5l3 2', 'M4.2 12a7.8 7.8 0 1 0 2.3-5.5L4.2 8.8', 'M4.2 4.5v4.3h4.3'],
  back: ['m14.5 5-7 7 7 7'],
  next: ['m9.5 5 7 7-7 7'],
  up: ['m5 14.5 7-7 7 7'],
  down: ['m5 9.5 7 7 7-7'],
  pick: ['M12 4l1.9 5.1L19 11l-5.1 1.9L12 18l-1.9-5.1L5 11l5.1-1.9z', 'M19 16v4M17 18h4'],
  trailer: ['M4 6h16v12H4z', 'm10.5 9.5 4 2.5-4 2.5z'],
  sound: ['M4 9.5v5h3.5L12 18V6L7.5 9.5z', 'M15.5 9a4.2 4.2 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11'],
  silent: ['M4 9.5v5h3.5L12 18V6L7.5 9.5z', 'm16 9.5 5 5M21 9.5l-5 5'],
  subtitles: ['M4 6h16v12H4z', 'M7 14.5h5M14.5 14.5H17M7 11h2.5M12 11h5'],
  erase: ['M8.5 5.5H21v13H8.5L3 12z', 'm12 9.5 5 5M17 9.5l-5 5'],
  quality: ['M3 6h18v12H3z', 'M7 9.5v5M10.5 9.5v5M7 12h3.5M13.8 9.5h1.4a2.5 2.5 0 0 1 0 5h-1.4z'],
  download: ['M12 4v11', 'm7.5 11 4.5 4.5 4.5-4.5', 'M5 19.5h14'],
  plus: ['M12 5v14M5 12h14'],
  check: ['m5 12.5 4.5 4.5L19 7.5'],
  dots: ['M5.5 11.9v.2M12 11.9v.2M18.5 11.9v.2'],
  full: ['M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5'],
  trouble: ['M12 4a8 8 0 1 1 0 16 8 8 0 0 1 0-16z', 'M12 8.5v4.5', 'M12 16v.2'],
  dislike: ['M17 4h3a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-3', 'M17 13l-3.4 6.4a1.5 1.5 0 0 1-2.6-.9V14H5.3a1.8 1.8 0 0 1-1.7-2.2l1.4-6A2 2 0 0 1 7 4h10z'],
  mic: ['M9 6.5a3 3 0 0 1 6 0v4a3 3 0 0 1-6 0z', 'M6 10.5a6 6 0 0 0 12 0', 'M12 16.5v4M8.5 20.5h7'],
};
const SOLID = {
  play: 'M7 4.5v15l12.5-7.5z',
  pause: 'M6.5 5h4v14h-4zM13.5 5h4v14h-4z',
  previous: 'M5.5 5H8v14H5.5zM19 5v14L9.5 12z',
  following: 'M16 5h2.5v14H16zM5 5v14l9.5-7z',
  savedOn: 'M6 4h12v16l-6-4.5L6 20z',
  phoneOn: 'M8 2.5h8a2 2 0 0 1 2 2v15a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2v-15a2 2 0 0 1 2-2zm2.5 2a.6.6 0 0 0 0 1.2h3a.6.6 0 0 0 0-1.2h-3zm-.5 13.7a.7.7 0 0 0 0 1.4h4a.7.7 0 0 0 0-1.4h-4z',
  popcorn: 'M12 2.5a5.5 5.5 0 0 1 5.4 4.6A5 5 0 0 1 20 16a5 5 0 0 1-8 4 5 5 0 0 1-8-4 5 5 0 0 1 2.6-8.9A5.5 5.5 0 0 1 12 2.5z',
};

export function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('icon');
  const filledMic = name === 'micOn';
  if (SOLID[name]) svg.classList.add('icon-solid');
  if (name === 'phoneOn') svg.classList.add('icon-cut');
  if (filledMic) svg.classList.add('icon-mic-on');
  const list = filledMic ? PATHS.mic : (PATHS[name] ?? [SOLID[name]]);
  list.forEach((d, i) => {
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    if (filledMic && i === 0) path.classList.add('icon-fill');
    svg.append(path);
  });
  return svg;
}

// Long lettered names step down so they never exceed two lines or run out of their card.
function logoTextEl(name, { heading = true } = {}) {
  const text = String(name ?? '');
  const size = text.length > 36 ? ' is-longer' : text.length > 20 ? ' is-long' : '';
  return el(heading ? 'h1' : 'span', { class: `logo-text${size}` }, text);
}

// Logos differ a lot in shape, so they get the same area and not the same width.
export function logo(t, { maxW, maxH, area }, { lazy = true, onError = null } = {}) {
  if (!t.logo) return logoTextEl(t.name);
  const ratio = t.logoRatio || 3;
  const img = watchLoad(el('img', { class: 'logo', src: lazy ? t.logo : null, alt: t.name, decoding: 'async', draggable: 'false' }), {
    onError: () => {
      if (t.fromService) source.reportStalePicture?.();
      if (onError) { onError(img); return; }
      const fallback = logoTextEl(t.name);
      if (img.parentNode) img.parentNode.replaceChild(fallback, img);
    },
  });
  if (!lazy) img.dataset.src = t.logo;
  const width = Math.min(maxW, maxH * ratio, Math.sqrt(area * ratio));
  img.style.setProperty('--logo-w', width.toFixed(1));
  img.style.setProperty('--logo-ratio', ratio);
  return img;
}

const STAR = 'M12 1 15.1 8.2 23 9 17 14.2 18.8 22 12 17.9 5.2 22 7 14.2 1 9 8.9 8.2z';
export function rating(t) {
  if (ratingOf(t) === null) return null;
  const number = decimal(ratingOf(t));
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '1 1 22 21');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', STAR);
  svg.append(path);
  return el('span', { class: 'rating', role: 'img', 'aria-label': tr('rated', { rating: number }) }, svg, number);
}

export const lengthLine = (t, { rated = false } = {}) => el('p', { class: 'length' },
  rated && rating(t), el('span', {}, costLine(t, store.progress(t.id)).join(' · ')));

// Genres (at most three) and popularity on a quiet second line. Kept in the DOM on TV/desktop so buttons never jump.
export function kindsLine(t, { keepSpace = false } = {}) {
  const text = !store.progress(t.id) ? [genreLine(t), chartLabel(t)].filter(Boolean).join(' · ') : '';
  if (!text && !keepSpace) return null;
  return el('p', { class: 'kinds quiet', 'aria-hidden': text ? null : 'true' }, text);
}

// A watcher only tells when something changes. When the end is still near after more was drawn, it has to look again.
export function lookAgain(watcher, end) {
  watcher?.unobserve(end);
  watcher?.observe(end);
}

export function paintCardTick(node, on) {
  if (!node) return;
  const ticked = Boolean(on);
  node.classList.toggle('is-ticked', ticked);
  node.setAttribute('aria-pressed', String(ticked));
}

export function bar(at) {
  const fill = el('i');
  fill.style.transform = `scaleX(${Math.max(0.02, Math.min(1, at))})`;
  return el('span', { class: 'bar' }, fill);
}

const composedOnly = typeof location !== 'undefined' && new URLSearchParams(location.search).get('composed') === '1';

// One title. Every card is the same wide size, also when there is only an upright poster:
// the poster shows its upper part, dark at the bottom, with the name in letters.
// `lazy: false` leaves the picture unloaded, for the TV, which decides itself what to load.
export function card(t, { watching = false, lazy = true, caption = false, soon = false, tick = false, ticked = false, ...props } = {}) {
  const progress = watching && store.progress(t.id);
  const soonDate = soon && t.outOn ? formatDayMonth(t.outOn) : '';
  // A series in progress shows the episode, with the series logo on it.
  const still = progress && t.kind === 'series' && (progress.still || episode(t, progress.s, progress.e)?.still);
  const art = artOf(composedOnly && !t.fromService ? { ...t, card: null } : t);
  const poster = !still && art.tall;
  const composed = Boolean(still) || art.way !== 'titled';
  const img = el('img', { class: 'art', alt: '', loading: lazy ? 'lazy' : null, decoding: 'async', draggable: 'false' });
  const src = still || art.card;
  if (src) img.dataset.src = src;
  if (src && lazy) img.src = src;
  const label = progress ? `${t.name}, ${leftLabel(t, progress)}` : soonDate ? `${t.name}, ${soonDate}` : t.name;
  const face = el('span', { class: `face${composed ? ' composed' : ''}${poster ? ' is-poster' : ''}${progress ? ' has-bar' : ''}` },
    img,
    composed && el('span', { class: 'face-shade' }),
    composed && logo(!still && (art.way === 'text' || poster) ? { ...t, logo: null } : t, { maxW: 58, maxH: 28, area: 900 }, { lazy }),
    soonDate && el('span', { class: 'card-soon' }, soonDate),
    tick && el('span', { class: 'card-tick', 'aria-hidden': 'true' }, icon('check')),
    progress && !progress.isNew && progress.at > 0 && bar(progress.at));
  // If a card's picture answers 404 (e.g. an old remembered page), show its name in letters and refresh quietly.
  const showNameFallback = () => {
    face.classList.add('composed', 'is-missing');
    if (!face.querySelector('.logo-text')) {
      const brokenLogo = face.querySelector('img.logo');
      const textNode = logoTextEl(t.name);
      if (brokenLogo && !brokenLogo.classList.contains('is-loaded')) {
        brokenLogo.parentNode?.replaceChild(textNode, brokenLogo);
      } else if (!brokenLogo) {
        const barEl = face.querySelector('.bar');
        if (barEl) barEl.before(textNode);
        else face.append(textNode);
      }
    }
    if (t.fromService) source.reportStalePicture?.();
  };
  watchLoad(img, { onError: showNameFallback });
  if (!src && !face.querySelector('.logo-text') && !face.querySelector('img.logo')) showNameFallback();
  const isTicked = tick && Boolean(ticked);
  return el('button', {
    type: 'button',
    class: `card${tick ? ' is-tick' : ''}${isTicked ? ' is-ticked' : ''}`,
    'data-id': t.id,
    'aria-label': label,
    'aria-pressed': tick ? String(isTicked) : null,
    ...props,
  },
    face, caption && progress && el('span', { class: 'caption' }, leftLabel(t, progress)));
}

// Calm empty cards while a new profile's page or a search is not ready yet.
export const emptyCard = () => el('div', { class: 'card card-empty', 'aria-hidden': 'true' }, el('span', { class: 'face' }));
export const emptyRow = (count = 5) => el('section', { class: 'row row-empty', 'aria-hidden': 'true' },
  el('div', { class: 'row-head-empty' }),
  el('div', { class: 'track' }, Array.from({ length: count }, emptyCard)));

// Our own name, for the screens where somebody arrives: who's watching, the code, and about.
export const ourName = () => el('img', { class: 'our-name', src: assetUrl('assets/couch.svg'), alt: '', draggable: 'false' });
export const avatar = (p) => el('img', { class: 'avatar', src: assetUrl(p.avatar), alt: '', draggable: 'false' });

export const button = (label, iconName, props = {}) =>
  el('button', { type: 'button', ...props, class: `btn ${props.class ?? ''}` }, iconName && icon(iconName), el('span', {}, label));

// The main button of a title. Movies and series get the same one with different words.
// The title page adds the episode's name.
export function playButton(t, { named = false, progress = store.progress(t.id), ...props } = {}) {
  const { label, note } = playTarget(t, progress);
  const node = button(label, 'play', { ...props, class: `btn-main ${props.class ?? ''}` });
  if (named && note) node.append(el('span', { class: 'btn-note' }, note));
  return node;
}

// Trailers that somebody asks for. The words say what the next press does. state: off, on or failed.
// No YouTube trailer on Tizen 4.
export const trailerButton = (t, props = {}) => (t.trailer && !isTizen4() ? button(tr('trailer.off'), 'trailer', { ...props, class: 'btn-trailer' }) : null);
export function paintTrailer(node, state) {
  node?.replaceChildren(icon('trailer'), el('span', {}, tr(`trailer.${state}`)));
}

export function genreTile(tile, { lazy = true, ...props } = {}) {
  const src = tile.face ? artOf(tile.face).small : null;
  const img = src ? watchLoad(el('img', { class: 'art', src: lazy ? src : null, alt: '', loading: lazy ? 'lazy' : null, decoding: 'async', draggable: 'false' })) : null;
  if (img && !lazy) img.dataset.src = src;
  return el('button', { type: 'button', class: 'card genre', ...props },
    el('span', { class: 'face' }, img, el('span', { class: 'genre-shade' }), el('span', { class: 'genre-name' }, tile.name)));
}

// Channel logo: real service picture (never stretched, rounded app-icon corners, light tile if dark pixels,
// letter fallback if missing/404) or simple flat colour mark beside bold lettering for ?demo=1.
export function channelLogo(c, { large = false, lazy = true, tile = null } = {}) {
  if (c.fromService) {
    if (!c.logo) return el('span', { class: `ch-logo ch-logo-text${large ? ' is-large' : ''}`, 'aria-hidden': 'true' }, c.name);
    const key = c.logoFile || c.logo;
    const badge = el('span', { class: `ch-logo ch-logo-pic${large ? ' is-large' : ''}`, 'aria-hidden': 'true' });
    const toneTarget = tile || badge;
    paintLogoTone(toneTarget, logoToneOf(key));
    if (logoWide.get(key)) badge.classList.add('is-wide');
    const img = el('img', {
      class: 'ch-img',
      alt: '',
      loading: lazy ? 'lazy' : null,
      decoding: 'async',
      draggable: 'false',
      crossorigin: baseUrl() ? 'anonymous' : null,
    });
    if (lazy) img.src = c.logo;
    else img.dataset.src = c.logo;
    watchLoad(img, {
      onLoad: () => {
        judgeLogoTone(img, key, toneTarget);
        if (img.naturalWidth && img.naturalHeight) {
          const wide = (img.naturalWidth / img.naturalHeight) > LOGO_WIDE_RATIO;
          logoWide.set(key, wide);
          badge.classList.toggle('is-wide', wide);
        }
      },
      onError: () => {
        badge.className = `ch-logo ch-logo-text${large ? ' is-large' : ''}`;
        badge.classList.remove('is-wide');
        paintLogoTone(badge, null);
        paintLogoTone(toneTarget, null);
        badge.replaceChildren(c.name);
        source.reportStalePicture?.();
      },
    });
    badge.append(img);
    return badge;
  }
  const badge = el('span', { class: `ch-logo${large ? ' is-large' : ''}`, 'aria-hidden': 'true' },
    el('i', { class: 'ch-dot' }),
    el('span', { class: 'ch-mark' }, c.mark));
  if (c.color) badge.style.setProperty('--ch-color', c.color);
  return badge;
}

export function saveButton(t, props = {}) {
  const btn = button(tr('save.off'), 'saved', props);
  const paint = () => {
    const on = store.isSaved(t.id);
    btn.replaceChildren(icon(on ? 'savedOn' : 'saved'), el('span', {}, tr(on ? 'save.on' : 'save.off')));
    btn.setAttribute('aria-pressed', String(on));
  };
  btn.addEventListener('click', async () => {
    const profileId = store.profileId;
    const next = store.toggleSaved(t.id);
    paint();
    if (source.isDemo || !profileId) return;
    source.optimisticSave(profileId, t.id, next);
    const res = await source.save(profileId, t.id, next);
    if (!res.ok) {
      // Service refused: roll back the state and repaint at once.
      if (store.profileId === profileId && store.isSaved(t.id) === next) store.toggleSaved(t.id);
      source.rollbackSave(profileId, t.id);
      paint();
    }
  });
  paint();
  return btn;
}

function downloadFileName(t, at) {
  const base = at ? `${t.name} ${at}` : t.name;
  return String(base || 'download').replace(/[\\/:*?"<>|\u0000-\u001f]+/g, ' ').replace(/\s+/g, ' ').trim();
}

function triggerBrowserDownload(url, name) {
  const safe = safePlayUrl(url);
  if (!safe) return false;
  const link = el('a', { href: safe, download: name, rel: 'noopener noreferrer', hidden: true });
  document.body.append(link);
  link.click();
  link.remove();
  return true;
}

// Desktop and phone only (never on a TV): downloads what Play would play now, with no progress report and nothing marked watched.
export function downloadButton(t, view) {
  const { s, e } = playTarget(t, store.progress(t.id));
  const at = s ? tr('episode.at', { s, e }) : null;
  const label = at ? tr('download.episode', { at }) : tr('download');
  const what = at ? `${t.name} ${at}` : t.name;
  const route = playRoute(t, store.progress(t.id));
  const word = t.kind === 'movie' ? 'movie' : 'episode';
  let busy = false;
  let pollTimer = null;
  let handoffTimer = null;
  let activePlayId = null;
  let isFetching = false;

  const btn = el('button', { type: 'button', class: 'btn btn-download', 'aria-label': label, title: label },
    icon('download'), el('span', {}, label));

  const paint = (isBusy) => {
    busy = isBusy;
    const text = isBusy ? tr('download.busy') : label;
    btn.classList.toggle('is-busy', isBusy);
    if (isBusy) btn.setAttribute('aria-busy', 'true');
    else btn.removeAttribute('aria-busy');
    btn.setAttribute('aria-label', text);
    btn.setAttribute('title', text);
    btn.replaceChildren(icon('download'), el('span', {}, text));
  };

  const cancel = () => {
    clearTimeout(pollTimer);
    clearTimeout(handoffTimer);
    pollTimer = null;
    handoffTimer = null;
    const pid = activePlayId;
    const keepFetching = isFetching;
    activePlayId = null;
    isFetching = false;
    if (pid && !keepFetching && store.profileId) source.playCancel(store.profileId, pid);
    if (view.cancelDownload === cancel) view.cancelDownload = null;
    busy = false;
  };

  const finish = () => {
    clearTimeout(pollTimer);
    clearTimeout(handoffTimer);
    pollTimer = null;
    handoffTimer = null;
    activePlayId = null;
    if (view.cancelDownload === cancel) view.cancelDownload = null;
    if (btn.isConnected) paint(false);
    else busy = false;
  };

  const handleResult = (res, gen, profileId) => {
    if (gen !== view.gen) {
      if (res?.ok && res.status === 'searching' && res.playId && profileId) {
        source.playCancel(profileId, res.playId);
      }
      finish();
      return;
    }
    if (res?.notFound) {
      source.dropStaleTitle(profileId, route.id);
      finish();
      return;
    }
    if (res?.ok && (res.status === 'searching' || res.status === 'fetching') && res.playId) {
      activePlayId = res.playId;
      isFetching = res.status === 'fetching';
      pollTimer = setTimeout(async () => {
        pollTimer = null;
        if (gen !== view.gen || !busy) return;
        const next = await source.playPoll(profileId, activePlayId);
        handleResult(next, gen, profileId);
      }, isFetching ? 3000 : DOWNLOAD_POLL_MS);
      return;
    }
    if (res?.ok && res.status === 'ready' && res.data?.stream) {
      const safe = safePlayUrl(res.data.stream);
      if (!safe) {
        finish();
        notice(view, tr('player.broken'));
        return;
      }
      clearTimeout(pollTimer);
      pollTimer = null;
      activePlayId = null;
      const name = downloadFileName(t, at);
      if (downloadInShell(safe, name)) {
        finish();
      } else {
        triggerBrowserDownload(safe, name);
        // Keep "Getting ready…" visible while the browser connects to the attachment address.
        handoffTimer = setTimeout(() => finish(), DOWNLOAD_HANDOFF_MS);
      }
      return;
    }
    finish();
    if (res?.ok && res.status === 'not_playable') {
      notice(view, tr(`wait.notPlayable.${word}`));
      return;
    }
    notice(view, tr(`wait.none.${word}`));
  };

  btn.addEventListener('click', async () => {
    if (source.isDemo) {
      notice(view, tr('download.would', { title: what }));
      return;
    }
    if (busy) return;
    const profileId = store.profileId;
    if (!profileId) return;
    const gen = view.gen;
    view.cancelDownload?.();
    view.cancelDownload = cancel;
    paint(true);
    const res = await source.playStart(profileId, route, { early: false, refresh: false, canPlay: deviceAbilities() });
    handleResult(res, gen, profileId);
  });

  return btn;
}

// One line at the bottom of the screen, for a few seconds. Optional single action (e.g. Undo).
const NOTICE_MS = 4500;
const noticeTimers = new WeakMap();
export function showNotice(view, text, { action = null, duration = NOTICE_MS } = {}) {
  if (!view?.el) return null;
  clearTimeout(noticeTimers.get(view));
  view.el.querySelectorAll('.notice').forEach((n) => n.remove());
  let node;
  if (action && action.label) {
    const actBtn = el('button', {
      type: 'button',
      class: 'btn btn-text notice-action',
      onclick: () => {
        clearTimeout(noticeTimers.get(view));
        node.remove();
        action.act?.();
      },
    }, action.label);
    node = el('div', { class: 'notice is-action', role: 'status' }, el('span', { class: 'notice-text' }, text), actBtn);
  } else {
    node = el('p', { class: 'notice', role: 'status' }, text);
  }
  view.el.append(node);
  riseIn(node);
  noticeTimers.set(view, setTimeout(() => { if (node.isConnected) leave(node); }, duration));
  return node;
}

function notice(view, text) { showNotice(view, text); }

export const calm = isNone;
export { fadeIn };

// Cuts text that is too long for its lines after a whole word. The browser alone cuts through words.
// The full text is kept, so it can be fitted again when the size changes.
const fullText = new WeakMap();
export function fitWords(node) {
  const text = fullText.get(node) ?? node.textContent;
  fullText.set(node, text);
  node.textContent = text;
  const tooLong = () => node.scrollHeight > node.clientHeight + 1;
  if (!tooLong()) return;
  const words = text.split(' ');
  let fits = 0;
  let over = words.length;
  while (over - fits > 1) {
    const mid = (fits + over) >> 1;
    node.textContent = `${words.slice(0, mid).join(' ').replace(/[\s,;:.–-]+$/, '')}…`;
    if (tooLong()) over = mid; else fits = mid;
  }
  node.textContent = `${words.slice(0, fits).join(' ').replace(/[\s,;:.–-]+$/, '')}…`;
}
