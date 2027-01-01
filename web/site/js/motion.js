// Calm motion: one curve, one table of times, and one switch for full, light and none.
// Everything moves with transform and opacity only, and movement never blocks the next press.

export const CURVE = 'cubic-bezier(0.2, 0, 0, 1)';
export const LEVELS = ['full', 'light', 'none'];

export const TIME = {
  press: 120,      // press sink, held at least 120 ms
  leave: 150,      // pages, dialogs and menus leaving (90 to 220 ms)
  fade: 160,       // short fades, and what light mode uses
  move: 240,       // TV rows and tracks
  arrive: 260,     // pages rising 8px and fading in (240 to 320 ms)
  dialog: 280,     // dialogs and menus arriving (240 to 320 ms)
  glideTv: 240,    // white fill gliding on the TV
  glideMouse: 400, // white fill gliding with a mouse
  stagger: 20,     // menu lines following each other (12 to 28 ms)
  stage: 420,      // stage backdrop crossfade
};

const LIGHT_TIME = {
  press: 0,
  leave: 120,
  fade: 140,
  move: 0,
  arrive: 160,
  dialog: 160,
  glideTv: 0,
  glideMouse: 0,
  stagger: 0,
  stage: 240,
};

const STAGGER_MAX = 12;
const FILLABLE = '.btn, .person, .rail-item, .key, .setting, .tab, .choice, .chip, .player-bar .round';
const PRESSABLE = `${FILLABLE}, .card, .round, .channel-row, .episode, .player-middle-btn`;

let chosen = null;

// Samsung TVs from around 2018 (Tizen 4, Chromium 56) start in light mode.
export function isTizen4(ua = globalThis.navigator?.userAgent ?? '') {
  if (/Tizen\s*4\b/i.test(ua)) return true;
  const chrome = ua.match(/Chrom(?:e|ium)\/(\d+)/i);
  return Boolean(chrome && Number(chrome[1]) <= 60);
}

export const reducedMotion = () => Boolean(globalThis.matchMedia?.('(prefers-reduced-motion: reduce)').matches);

// One switch: 'full', 'light', 'none', or null to decide automatically.
export function setLevel(value) {
  chosen = LEVELS.includes(value) ? value : null;
  applyMotion();
}

export const chosenLevel = () => chosen;

export function level() {
  if (reducedMotion()) return 'none';
  if (chosen) return chosen;
  return isTizen4() ? 'light' : 'full';
}

export const isFull = () => level() === 'full';
export const isNone = () => level() === 'none';

export function ms(name) {
  const mode = level();
  if (mode === 'none') return 0;
  return (mode === 'light' ? LIGHT_TIME : TIME)[name] ?? 0;
}

const CSS_TIMES = ['press', 'leave', 'fade', 'move', 'arrive', 'dialog', 'stage'];

export function applyMotion(root = globalThis.document?.querySelector?.('#screen')) {
  const mode = level();
  for (const target of [root, globalThis.document?.body]) {
    if (!target) continue;
    target.setAttribute?.('data-motion', mode);
    if (!target.style?.setProperty) continue;
    target.style.setProperty('--ease', CURVE);
    for (const key of CSS_TIMES) target.style.setProperty(`--t-${key}`, `${ms(key)}ms`);
  }
  return mode;
}

export function hasLayout(node) {
  const box = node?.getBoundingClientRect?.();
  return Boolean(box && box.width > 0 && box.height > 0);
}

// Short fade, used for swapping text and light-mode arrivals.
export function fadeIn(node, duration = TIME.fade) {
  if (!node || isNone()) return null;
  const d = isFull() ? duration : TIME.fade;
  return node.animate([{ opacity: 0 }, { opacity: 1 }], { duration: d, easing: CURVE });
}

// Pages and dialogs rise 8px and fade in over 240 to 320 ms (light: short fade only).
export function riseIn(node, { duration = TIME.arrive, distance = 8 } = {}) {
  if (!node || isNone()) return null;
  if (!isFull()) return fadeIn(node, LIGHT_TIME.arrive);
  return node.animate(
    [{ opacity: 0, transform: `translate3d(0, ${distance}px, 0)` }, { opacity: 1, transform: 'none' }],
    { duration, easing: CURVE },
  );
}

// Menus unroll and their lines follow each other 12 to 28 ms apart. Transform and opacity only.
export function unroll(box, items = [], { origin = 'top', distance = 6 } = {}) {
  if (isNone()) return;
  if (!isFull()) {
    if (box) fadeIn(box, LIGHT_TIME.dialog);
    return;
  }
  if (box) {
    const start = origin === 'bottom' ? distance : -distance;
    box.animate(
      [{ opacity: 0, transform: `translate3d(0, ${start}px, 0) scaleY(0.94)` }, { opacity: 1, transform: 'none' }],
      { duration: TIME.dialog, easing: CURVE },
    );
  }
  items.slice(0, STAGGER_MAX).forEach((item, i) => {
    item.animate(
      [{ opacity: 0, transform: 'translate3d(0, -4px, 0)' }, { opacity: 1, transform: 'none' }],
      { duration: TIME.arrive, delay: i * TIME.stagger, easing: CURVE, fill: 'backwards' },
    );
  });
}

// Dialogs and leaving layers depart in 90 to 220 ms without blocking input.
export function leave(node, { duration = TIME.leave, distance = 4, force = false } = {}) {
  if (!node || !node.parentNode) return;
  if (isNone() || (!force && !hasLayout(node))) {
    node.remove();
    return;
  }
  const d = isFull() ? duration : Math.min(duration, LIGHT_TIME.leave);
  node.classList.add('is-leaving');
  node.setAttribute('aria-hidden', 'true');
  node.setAttribute('inert', '');
  const frames = isFull() && distance
    ? [{ opacity: 1, transform: 'none' }, { opacity: 0, transform: `translate3d(0, ${distance}px, 0)` }]
    : [{ opacity: 1 }, { opacity: 0 }];
  node.animate(frames, { duration: d, easing: CURVE, fill: 'forwards' });
  setTimeout(() => node.remove(), d);
}

// Snapshots an outgoing screen so it fades out cleanly while the new screen rises in at once.
// Copies nothing unless motion is full (avoids cloning DOM trees on Tizen 4 / light mode).
export function swapPage(viewEl) {
  const parent = viewEl?.parentNode;
  if (!parent) return;
  parent.querySelectorAll('.page-leaving').forEach((n) => n.remove());
  if (!isFull() || !hasLayout(viewEl) || !viewEl.cloneNode || !viewEl.childNodes.length) return;
  if (viewEl.querySelector('.opening') || viewEl.querySelector('.loading')) return;
  const ghost = viewEl.cloneNode(true);
  ghost.querySelectorAll('iframe, .is-leaving, .glide-fill').forEach((n) => n.remove());
  ghost.classList.add('page-leaving');
  parent.append(ghost);
  leave(ghost, { duration: TIME.leave, distance: 0, force: true });
}

// Marks an incoming screen container so CSS keyframes rise it 8px in full mode or fade it in light mode.
export function enterPage(node) {
  if (!node || isNone()) return;
  node.classList.add('is-entering');
}

// A press sinks a little for at least 120 ms, even for a quick tap or Enter press.
const pressTimers = new WeakMap();
export function tap(node) {
  if (!node || isNone()) return;
  clearTimeout(pressTimers.get(node));
  node.classList.add('is-pressed');
  pressTimers.set(node, setTimeout(() => {
    node.classList.remove('is-pressed');
    pressTimers.delete(node);
  }, TIME.press));
}

export function bindPress(root) {
  let held = null;
  let downAt = 0;
  const release = () => {
    if (!held) return;
    const node = held;
    held = null;
    const left = Math.max(0, TIME.press - (Date.now() - downAt));
    clearTimeout(pressTimers.get(node));
    pressTimers.set(node, setTimeout(() => {
      node.classList.remove('is-pressed');
      pressTimers.delete(node);
    }, left));
  };
  root.addEventListener('pointerdown', (event) => {
    if (isNone() || (event.button && event.button !== 0)) return;
    const target = event.target?.closest?.(PRESSABLE);
    if (!target) return;
    release();
    clearTimeout(pressTimers.get(target));
    held = target;
    downAt = Date.now();
    target.classList.add('is-pressed');
  });
  for (const type of ['pointerup', 'pointercancel', 'pointerleave']) root.addEventListener(type, release);
}

// A menu lies over the page: the fill never flies from one to the other, it starts where the menu starts.
const layerOf = (node) => node?.closest?.('.panel, .ask, .rail') ?? null;

// Glides the white (or soft hover) fill from one item to the next using transform only.
// Moving again mid-flight reads the live visual rect and heads straight for the new target.
export class Glider {
  constructor({ soft = false } = {}) {
    this.soft = soft;
    this.last = null;
    this.active = null;
    this.anim = null;
    this.timer = null;
    this.fill = null;
  }

  ensureFill() {
    if (!this.fill) {
      this.fill = document.createElement('i');
      this.fill.className = this.soft ? 'glide-fill is-soft' : 'glide-fill';
      this.fill.setAttribute('aria-hidden', 'true');
    }
    return this.fill;
  }

  move(next, { duration = TIME.glideTv } = {}) {
    if (!isFull()) { this.clear(); return; }
    if (!next || !next.matches?.(FILLABLE) || next.classList.contains('card')) { this.clear(); return; }
    if (next === this.last) return;
    if (this.last && layerOf(this.last) !== layerOf(next)) this.clear();

    const fromNode = this.last;
    fromNode?.classList.remove('has-landed');
    const fromRect = this.active && this.fill?.isConnected
      ? this.fill.getBoundingClientRect()
      : (fromNode && fromNode.isConnected ? fromNode.getBoundingClientRect() : null);

    this.land();
    this.last = next;

    const toRect = next.getBoundingClientRect();
    if (!fromRect || fromRect.width <= 0 || fromRect.height <= 0 || toRect.width <= 0 || toRect.height <= 0) return;

    const host = next.closest?.('#screen');
    const hostRect = host?.offsetWidth ? host.getBoundingClientRect() : null;
    const scaleX = hostRect && host.offsetWidth ? hostRect.width / host.offsetWidth : 1;
    const scaleY = hostRect && host.offsetHeight ? hostRect.height / host.offsetHeight : 1;
    const dx = (fromRect.left - toRect.left) / (scaleX || 1);
    const dy = (fromRect.top - toRect.top) / (scaleY || 1);
    const sx = fromRect.width / toRect.width;
    const sy = fromRect.height / toRect.height;
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1 && Math.abs(sx - 1) < 0.02 && Math.abs(sy - 1) < 0.02) return;

    const fill = this.ensureFill();
    this.active = next;
    next.classList.add(this.soft ? 'is-gliding-soft' : 'is-gliding');
    next.prepend(fill);
    this.anim = fill.animate(
      [{ transform: `translate3d(${dx.toFixed(1)}px, ${dy.toFixed(1)}px, 0) scale(${sx.toFixed(4)}, ${sy.toFixed(4)})` }, { transform: 'none' }],
      { duration, easing: CURVE },
    );
    this.timer = setTimeout(() => this.land(), duration);
  }

  // Finishes a flight cleanly so CSS takes over with zero leftover DOM.
  land() {
    clearTimeout(this.timer);
    this.timer = null;
    if (this.anim) { this.anim.cancel(); this.anim = null; }
    if (this.active) {
      this.active.classList.remove('is-gliding', 'is-gliding-soft');
      this.active.classList.add('has-landed'); // the fill is there already, so it must not fade in again
      this.active = null;
    }
    this.fill?.remove();
  }

  clear() {
    this.land();
    this.last?.classList.remove('has-landed');
    this.last = null;
  }
}
