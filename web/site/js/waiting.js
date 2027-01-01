// Custom waiting screen while a movie or episode is still being fetched:
// the viewer's own animal (drawn strictly from js/faces.js: head, ears, eyes; no mouth, body or shading),
// its mood following the wait (curious -> 20s annoyed -> 60s fainted -> ready), and real progress or elapsed minutes.
import { el } from './dom.js';
import { colourHex, isAnimal, isColour } from './face.js';
import { FACES } from './faces.js';
import { tr } from './language.js';
import { CURVE, isFull, isNone } from './motion.js';

const NS = 'http://www.w3.org/2000/svg';
const EAR_PIVOTS = { fox: [71, 203], owl: [78, 182], cat: [76, 206] };

export const ANNOYED_MS = 20000;
export const FAINTED_MS = 60000;
const CURIOUS_GAPS = [2600, 3400, 2900, 3800];
const ANNOYED_TAP_MS = 2400;
const PEEK_FIRST_MS = 4500;
const PEEK_EVERY_MS = 7000;
const PEEK_HOLD_MS = 1500;
const ELAPSED_TICK_MS = 15000;
const LIGHT_FADE_MS = 140;

const svgNode = (tag, attrs = {}, ...kids) => {
  const n = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
  n.append(...kids);
  return n;
};

const joint = (cls, [x, y], ...kids) => {
  const g = svgNode('g', { class: cls }, ...kids);
  g.style.transformOrigin = `${x}px ${y}px`;
  return g;
};

const earPivot = (animalName, part) => {
  const p = EAR_PIVOTS[animalName];
  return p && part.name.startsWith('ear')
    ? [part.name === 'ear-left' ? p[0] : 400 - p[0], p[1]]
    : part.pivot;
};

function buildEyeGroup(part) {
  const circleShape = part.shapes.find(([tag]) => tag === 'circle') ?? part.shapes[0];
  const attrs = circleShape?.[1] ?? { cx: part.pivot[0], cy: part.pivot[1], r: 15, fill: '#222' };
  const cx = Number(attrs.cx ?? part.pivot[0]);
  const cy = Number(attrs.cy ?? part.pivot[1]);
  const r = Number(attrs.r ?? 15);
  const fill = attrs.fill ?? '#222';
  const halfD = `M ${(cx - r).toFixed(1)} ${cy.toFixed(1)} L ${(cx + r).toFixed(1)} ${cy.toFixed(1)} A ${r.toFixed(1)} ${r.toFixed(1)} 0 0 1 ${(cx - r).toFixed(1)} ${cy.toFixed(1)} Z`;
  const k = r * 0.72;
  const sw = Math.max(4.5, r * 0.34).toFixed(1);
  const open = svgNode('g', { class: 'wait-eye-open' }, ...part.shapes.map(([tag, a]) => svgNode(tag, a)));
  const half = svgNode('g', { class: 'wait-eye-half' }, svgNode('path', { fill, d: halfD }));
  const cross = svgNode('g', { class: 'wait-eye-cross' },
    svgNode('path', {
      fill: 'none', stroke: fill, 'stroke-width': sw, 'stroke-linecap': 'round',
      d: `M ${(cx - k).toFixed(1)} ${(cy - k).toFixed(1)} L ${(cx + k).toFixed(1)} ${(cy + k).toFixed(1)}`,
    }),
    svgNode('path', {
      fill: 'none', stroke: fill, 'stroke-width': sw, 'stroke-linecap': 'round',
      d: `M ${(cx + k).toFixed(1)} ${(cy - k).toFixed(1)} L ${(cx - k).toFixed(1)} ${(cy + k).toFixed(1)}`,
    }));
  return joint(`animal-${part.name}`, [cx, cy], open, half, cross);
}

// Draws any of the animals from js/faces.js with head, ears and three eye states (open, half-lid, cross).
export function buildWaitingFace(name, colour = 'own') {
  const safe = isAnimal(name) ? name : 'fox';
  const safeColour = isColour(colour) ? colour : 'own';
  const { neck, parts } = FACES[safe];
  const hasEars = parts.some((p) => p.name === 'ear-right' && p.shapes.length > 0);
  const rest = parts
    .filter((p) => !p.name.startsWith('eye'))
    .map((p) => joint(`animal-${p.name}`, earPivot(safe, p), ...p.shapes.map(([tag, a]) => svgNode(tag, a))));
  const eyes = parts
    .filter((p) => p.name.startsWith('eye'))
    .map(buildEyeGroup);
  const look = svgNode('g', { class: 'animal-look' }, ...eyes);
  const head = joint('animal-head', neck, ...rest, look);
  const tip = joint('wait-tip', [200, 220], head);
  const jump = joint('wait-jump', neck, tip);
  const svg = svgNode('svg', { viewBox: '0 0 400 400', class: 'animal wait-animal', 'aria-hidden': 'true' }, jump);
  svg.setAttribute('data-animal', safe);

  const disc = el('span', { class: 'wait-disc', 'aria-hidden': 'true' });
  disc.style.backgroundColor = colourHex(safe, safeColour);
  const host = el('span', { class: 'avatar wait-buddy', 'data-animal': safe, 'data-colour': safeColour, 'data-mood': 'curious' }, disc, svg);
  return { host, svg, hasEars, head, look, tip, jump };
}

export class FetchingView {
  constructor({ animal, colour, word, since = null, progress = null } = {}) {
    this.word = word === 'episode' ? 'episode' : 'movie';
    this.startedAt = Date.now();
    this.since = Number.isFinite(since) ? since : this.startedAt;
    const initProgress = typeof progress === 'number' && Number.isFinite(progress) ? Math.max(0, Math.min(1, progress)) : null;
    this.maxProgress = initProgress;
    this.progress = initProgress;
    this.mood = 'curious';
    this.timers = [];
    this.anims = [];
    this.stopped = false;

    this.face = buildWaitingFace(animal, colour);
    this.sentenceEl = el('p', { class: 'wait-line' }, tr(`wait.fetching.${this.word}`));
    this.percentEl = el('p', { class: 'wait-percent' });
    this.barFill = el('i');
    this.barEl = el('span', { class: 'bar wait-bar' }, this.barFill);
    this.knownEl = el('div', { class: 'wait-known' }, this.percentEl, this.barEl);
    this.elapsedEl = el('p', { class: 'wait-elapsed' });
    this.quietEl = el('p', { class: 'wait-quiet' }, tr('wait.fetching.quiet'));

    this.el = el('div', { class: 'wait-fetch', 'data-mood': 'curious', role: 'status' },
      this.face.host,
      this.sentenceEl,
      this.knownEl,
      this.elapsedEl,
      this.quietEl);

    this.paintProgress();
    this.scheduleMoodTransitions();
    this.runMoodAction();
    this.elapsedInterval = setInterval(() => {
      if (!this.stopped && this.progress === null) this.paintProgress();
    }, ELAPSED_TICK_MS);
  }

  later(fn, ms) {
    const id = setTimeout(() => {
      this.timers = this.timers.filter((t) => t !== id);
      if (!this.stopped) fn();
    }, ms);
    this.timers.push(id);
    return id;
  }

  clearMoodActions() {
    for (const id of this.actionTimers ?? []) clearTimeout(id);
    this.actionTimers = [];
    for (const a of this.anims) {
      try { a.cancel(); } catch { /* ignore */ }
    }
    this.anims = [];
    this.face.host.classList.remove('is-peeking');
  }

  actionLater(fn, ms) {
    this.actionTimers ??= [];
    const id = setTimeout(() => {
      this.actionTimers = this.actionTimers.filter((t) => t !== id);
      if (!this.stopped) fn();
    }, ms);
    this.actionTimers.push(id);
    return id;
  }

  trackAnim(target, frames, options) {
    if (!target?.animate) return null;
    const anim = target.animate(frames, options);
    this.anims.push(anim);
    return anim;
  }

  scheduleMoodTransitions() {
    this.later(() => {
      if (this.mood === 'curious') this.setMood('annoyed');
    }, ANNOYED_MS);
    this.later(() => {
      if (this.mood === 'curious' || this.mood === 'annoyed') this.setMood('fainted');
    }, FAINTED_MS);
  }

  setMood(next) {
    if (this.stopped || this.mood === next) return;
    this.mood = next;
    this.clearMoodActions();
    this.el.setAttribute('data-mood', next);
    this.face.host.setAttribute('data-mood', next);
    if (!isFull()) {
      // Light mode (old TVs): still pictures changing with a short fade. Reduced motion: same without fade.
      if (!isNone()) {
        this.trackAnim(this.face.svg, [{ opacity: 0.15 }, { opacity: 1 }], { duration: LIGHT_FADE_MS, easing: CURVE });
      }
      return;
    }
    this.runMoodAction();
  }

  runMoodAction() {
    if (this.stopped || !isFull()) return;
    if (this.mood === 'curious') {
      const steps = ['lookLeft', 'blink', 'lookRight', 'tilt', 'blink'];
      const loop = (turn) => {
        this.actionLater(() => {
          if (this.mood !== 'curious') return;
          if (document.visibilityState !== 'hidden') this.playCurious(steps[turn % steps.length]);
          loop(turn + 1);
        }, CURIOUS_GAPS[turn % CURIOUS_GAPS.length]);
      };
      loop(0);
    } else if (this.mood === 'annoyed') {
      const tap = () => {
        if (this.mood !== 'annoyed') return;
        if (document.visibilityState !== 'hidden') {
          if (this.face.hasEars) {
            const ear = this.face.svg.querySelector('.animal-ear-right');
            this.trackAnim(ear, [
              { offset: 0, transform: 'none', easing: CURVE },
              { offset: 0.22, transform: 'rotate(-13deg)', easing: CURVE },
              { offset: 0.48, transform: 'none', easing: CURVE },
              { offset: 0.72, transform: 'rotate(-10deg)', easing: CURVE },
              { offset: 1, transform: 'none', easing: CURVE },
            ], { duration: 540 });
          } else {
            this.trackAnim(this.face.head, [
              { offset: 0, transform: 'rotate(-4deg)', easing: CURVE },
              { offset: 0.45, transform: 'rotate(-7deg)', easing: CURVE },
              { offset: 1, transform: 'rotate(-4deg)', easing: CURVE },
            ], { duration: 480 });
          }
        }
        this.actionLater(tap, ANNOYED_TAP_MS);
      };
      this.actionLater(tap, 900);
    } else if (this.mood === 'fainted') {
      const peek = () => {
        if (this.mood !== 'fainted') return;
        if (document.visibilityState !== 'hidden') {
          this.face.host.classList.add('is-peeking');
          this.actionLater(() => {
            this.face.host.classList.remove('is-peeking');
          }, PEEK_HOLD_MS);
        }
        this.actionLater(peek, PEEK_EVERY_MS);
      };
      this.actionLater(peek, PEEK_FIRST_MS);
    } else if (this.mood === 'ready') {
      this.trackAnim(this.face.jump, [
        { offset: 0, transform: 'translate3d(0, 8px, 0)', easing: CURVE },
        { offset: 0.45, transform: 'translate3d(0, -24px, 0)', easing: CURVE },
        { offset: 1, transform: 'none', easing: CURVE },
      ], { duration: 340 });
    }
  }

  playCurious(step) {
    if (step === 'lookLeft' || step === 'lookRight') {
      const x = step === 'lookLeft' ? -10 : 10;
      this.trackAnim(this.face.look, [
        { offset: 0, transform: 'none', easing: CURVE },
        { offset: 0.25, transform: `translate(${x}px, -2px)`, easing: CURVE },
        { offset: 0.75, transform: `translate(${x}px, -2px)`, easing: CURVE },
        { offset: 1, transform: 'none', easing: CURVE },
      ], { duration: 1900 });
    } else if (step === 'tilt') {
      this.trackAnim(this.face.head, [
        { offset: 0, transform: 'none', easing: CURVE },
        { offset: 0.3, transform: 'rotate(6deg)', easing: CURVE },
        { offset: 0.72, transform: 'rotate(6deg)', easing: CURVE },
        { offset: 1, transform: 'none', easing: CURVE },
      ], { duration: 2000 });
    } else if (step === 'blink') {
      for (const cls of ['.animal-eye-left', '.animal-eye-right']) {
        const eye = this.face.svg.querySelector(cls);
        this.trackAnim(eye, [
          { offset: 0, transform: 'none', easing: CURVE },
          { offset: 0.32, transform: 'scaleY(0.16)', easing: CURVE },
          { offset: 0.46, transform: 'scaleY(0.16)', easing: CURVE },
          { offset: 1, transform: 'none', easing: CURVE },
        ], { duration: 320 });
      }
    }
  }

  update({ since = undefined, progress = undefined } = {}) {
    if (this.stopped) return;
    if (since !== undefined && Number.isFinite(since)) this.since = since;
    if (progress !== undefined) {
      if (typeof progress === 'number' && Number.isFinite(progress)) {
        const clamped = Math.max(0, Math.min(1, progress));
        this.maxProgress = this.maxProgress === null ? clamped : Math.max(this.maxProgress, clamped);
        this.progress = this.maxProgress;
      } else {
        this.progress = null;
      }
    }
    this.paintProgress();
  }

  paintProgress() {
    if (this.progress !== null) {
      const pct = Math.round(this.progress * 100);
      this.knownEl.hidden = false;
      this.elapsedEl.hidden = true;
      this.percentEl.textContent = `${pct}%`;
      this.barFill.style.transform = `scaleX(${this.progress})`;
      return;
    }
    this.knownEl.hidden = true;
    this.elapsedEl.hidden = false;
    const elapsedMs = Math.max(0, Date.now() - (this.since ?? this.startedAt));
    const minutes = Math.floor(elapsedMs / 60000);
    this.elapsedEl.textContent = minutes >= 1
      ? tr('wait.fetching.minutes', { n: minutes })
      : tr('wait.fetching.underMinute');
  }

  setReady() {
    if (this.stopped) return;
    for (const id of this.timers) clearTimeout(id);
    this.timers = [];
    this.setMood('ready');
  }

  stop() {
    this.stopped = true;
    for (const id of this.timers) clearTimeout(id);
    this.timers = [];
    clearInterval(this.elapsedInterval);
    this.elapsedInterval = null;
    this.clearMoodActions();
  }
}
