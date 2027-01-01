// The faces of the profile pictures, drawn from js/faces.js, and what makes them look alive:
// they blink, look around, and each animal has a habit of its own. Everything turns and scales around a joint
// in the measures of the picture, so it needs nothing that an old TV does not know.
// Without any movement a face is the profile picture itself. That is what reduced motion shows.
import { FACES } from './faces.js';
import { CURVE, isFull } from './motion.js';

const NS = 'http://www.w3.org/2000/svg';
const node = (tag, attributes, ...parts) => {
  const made = document.createElementNS(NS, tag);
  for (const [key, value] of Object.entries(attributes)) made.setAttribute(key, value);
  made.append(...parts);
  return made;
};
const joint = (name, [x, y], ...parts) => {
  const made = node('g', { class: `animal-${name}` }, ...parts);
  made.style.transformOrigin = `${x}px ${y}px`;
  return made;
};

// An ear that stands up turns inward around the outer end of its base, so that no corner of it comes from behind the head.
const EAR = { fox: [71, 203], owl: [78, 182], cat: [76, 206] };
const pivotOf = (name, part) => {
  const [x, y] = EAR[name] ?? [];
  return x && part.name.startsWith('ear') ? [part.name === 'ear-left' ? x : 400 - x, y] : part.pivot;
};

const own = (obj, key) => Object.prototype.hasOwnProperty.call(obj, key);

export const ANIMALS = Object.keys(FACES);
// The ones that people get by themselves. An animal that joined later stays out of it: who never chose a face gets it
// from this list by number, so a longer list would give a whole family other faces overnight.
const HANDED_OUT = ANIMALS.filter((name) => name !== 'crow');
// About eight calm background colours that suit a pure black app, starting with the animal's own.
export const COLOUR_HEX = {
  amber: '#d49e52',
  terracotta: '#c46d58',
  sage: '#6f8f5a',
  teal: '#4a7c7a',
  sky: '#7c98be',
  navy: '#355b7d',
  plum: '#734b69',
};
export const FACE_COLOURS = ['own', ...Object.keys(COLOUR_HEX)];

export const isAnimal = (name) => typeof name === 'string' && own(FACES, name);
export const isColour = (name) => typeof name === 'string' && (name === 'own' || own(COLOUR_HEX, name));
export function colourHex(name, colour) {
  const safe = isAnimal(name) ? name : 'fox';
  if (!colour || colour === 'own') return FACES[safe].bg;
  return own(COLOUR_HEX, colour) ? COLOUR_HEX[colour] : FACES[safe].bg;
}

// Deterministic household assignment for people who have not chosen a face yet.
// Depends only on the sorted ids of all profiles and explicit choices, so every device agrees.
function hashId(text) {
  let h = 2166136261;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

export function assignHouseholdFaces(profiles) {
  const list = Array.isArray(profiles) ? profiles : [];
  const usedAnimals = new Set();
  const usedPairs = new Set();
  const assigned = new Map();

  // Own choices always win.
  for (const p of list) {
    const chosen = p?.face;
    if (chosen && isAnimal(chosen.animal)) {
      const animal = chosen.animal;
      const colour = isColour(chosen.colour) ? chosen.colour : 'own';
      assigned.set(p.id, { animal, colour, chosen: { animal, colour } });
      usedAnimals.add(animal);
      usedPairs.add(`${animal}:${colour}`);
    }
  }

  // Remaining profiles in fixed UTF-16 id order so arrival order never matters.
  const without = list.filter((p) => p && !assigned.has(p.id)).sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  const seed = hashId(list.map((p) => String(p?.id ?? '')).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)).join('\0'));
  const altColours = [...FACE_COLOURS.slice(1), 'own'];

  for (let idx = 0; idx < without.length; idx++) {
    const p = without[idx];
    const start = ((hashId(String(p.id)) ^ seed) >>> 0) % HANDED_OUT.length;
    let picked = null;

    for (let step = 0; step < HANDED_OUT.length; step++) {
      const candidate = HANDED_OUT[(start + step) % HANDED_OUT.length];
      if (!usedAnimals.has(candidate)) {
        picked = { animal: candidate, colour: 'own' };
        break;
      }
    }

    // All of them are taken: reuse an animal with another colour.
    if (!picked) {
      outer:
      for (const colour of altColours) {
        for (let step = 0; step < HANDED_OUT.length; step++) {
          const candidate = HANDED_OUT[(start + step) % HANDED_OUT.length];
          if (!usedPairs.has(`${candidate}:${colour}`)) {
            picked = { animal: candidate, colour };
            break outer;
          }
        }
      }
    }

    if (!picked) {
      picked = {
        animal: HANDED_OUT[(start + idx) % HANDED_OUT.length],
        colour: altColours[idx % altColours.length],
      };
    }

    usedAnimals.add(picked.animal);
    usedPairs.add(`${picked.animal}:${picked.colour}`);
    assigned.set(p.id, { animal: picked.animal, colour: picked.colour, chosen: null });
  }

  return assigned;
}

// box: which part of the 400 by 400 picture to show. gaze: how far the eyes stand from their usual place.
export function animal(name, { box = '0 0 400 400', gaze = [0, 0] } = {}) {
  const safe = isAnimal(name) ? name : 'fox';
  const { neck, parts } = FACES[safe];
  const [eyes, rest] = [true, false].map((wanted) => parts.filter((p) => p.name.startsWith('eye') === wanted)
    .map((p) => joint(p.name, pivotOf(safe, p), ...p.shapes.map(([tag, attributes]) => node(tag, attributes)))));
  const look = node('g', { transform: `translate(${gaze.join(' ')})` }, node('g', { class: 'animal-look' }, ...eyes));
  const svg = node('svg', { viewBox: box, class: 'animal', 'aria-hidden': 'true' }, joint('lean', neck, joint('head', neck, ...rest, look)));
  svg.setAttribute('data-animal', safe);
  return svg;
}

// The same face in its round colour, in the place of a profile picture.
export function roundFace(name, colour = null) {
  const safe = isAnimal(name) ? name : 'fox';
  const safeColour = isColour(colour) ? colour : 'own';
  const round = document.createElement('span');
  round.className = 'avatar';
  round.setAttribute('data-animal', safe);
  round.setAttribute('data-colour', safeColour);
  round.style.backgroundColor = colourHex(safe, safeColour);
  round.append(animal(safe));
  return round;
}

// Moves -------------------------------------------------------------------
// Each part has its keys: [ms, transform, easing to the next one]. `at` is the moment that a picture is taken of it.

const STILL = 'none';
// An eye closes faster than it opens.
const blink = (from = 0) => [[from, STILL], [from + 110, 'scaleY(0.16)'], [from + 150, 'scaleY(0.16)', CURVE], [from + 340, STILL]];
const flick = (deg) => [[0, STILL], [120, `rotate(${deg}deg)`], [260, STILL], [380, `rotate(${deg * 0.6}deg)`], [560, STILL]];
const glance = (x) => ({ ms: 2100, at: 1000, look: [[0, STILL], [500, `translate(${x}px, 0px)`], [1600, `translate(${x}px, 0px)`], [2100, STILL]] });

export const MOVES = {
  greet: { ms: 640, at: 265, head: [[0, STILL], [240, 'rotate(-5deg)'], [640, STILL]], eyes: blink(140) },
  nod: { ms: 360, at: 165, head: [[0, STILL], [160, 'scale(1.015, 0.93)'], [360, STILL]] },
  blink: { ms: 340, at: 130, eyes: blink() },
  earLeft: { ms: 560, at: 120, 'ear-left': flick(8) },
  earRight: { ms: 560, at: 120, 'ear-right': flick(-8) },
  tilt: { ms: 2400, at: 1000, head: [[0, STILL], [550, 'rotate(7deg)'], [1700, 'rotate(7deg)'], [2400, STILL]] },
  // With one eye and then with the other, in short quick turns.
  peer: { ms: 2500, at: 600, head: [[0, STILL], [190, 'rotate(9deg)'], [1050, 'rotate(9deg)'], [1290, 'rotate(-7deg)'], [2050, 'rotate(-7deg)'], [2500, STILL]] },
  oneByOne: { ms: 800, at: 130, 'eye-left': blink(), 'eye-right': blink(420) },
  narrow: { ms: 2300, at: 1100, eyes: [[0, STILL], [750, 'scaleY(0.4)'], [1450, 'scaleY(0.4)'], [2300, STILL]] },
  lookLeft: glance(-9),
  lookRight: glance(9),
};

// What each animal is known for — each new animal gets one small habit from the existing kinds (blink, ear, tilt).
export const HABITS = {
  bear: 'tilt',
  cat: 'narrow',
  crow: 'peer',
  deer: 'earLeft',
  dog: 'tilt',
  duck: 'tilt',
  elephant: 'earLeft',
  fox: 'earLeft',
  frog: 'oneByOne',
  hedgehog: 'earLeft',
  koala: 'narrow',
  lion: 'narrow',
  monkey: 'earLeft',
  owl: 'oneByOne',
  panda: 'tilt',
  penguin: 'tilt',
  pig: 'earLeft',
  rabbit: 'earLeft',
  raccoon: 'narrow',
  'red-panda': 'tilt',
  sheep: 'earLeft',
  tiger: 'narrow',
  wolf: 'earLeft',
};
const hasEars = (name) => Boolean(FACES[name]?.parts?.some((p) => p.name === 'ear-right' && p.shapes.length > 0));
const habitOf = (name) => (own(HABITS, name) ? HABITS[name] : 'blink');
const GAPS = [3300, 4300, 3700, 4900]; // between two moves, so that no rhythm shows
const beats = (name, looks) => {
  const second = hasEars(name) ? 'earRight' : 'blink';
  const habit = habitOf(name);
  return looks ? ['lookLeft', 'blink', habit, 'lookRight', 'blink', second] : ['blink', habit, 'blink', second];
};
const SETTLE_MS = 120;

// For pictures of the preview: every face that would move stands still in one moment of it.
// 1: the greeting. 2: its habit. 3: the nod.
let frozen = null;
export function freeze(moment) { frozen = [1, 2, 3].includes(moment) ? moment : null; }

// Keeps one face alive at a time.
export class Life {
  // greets: once when a face is woken. looks: it also looks around. rest: how much of the usual pause there is between two moves.
  constructor({ greets = true, looks = false, rest = 1 } = {}) {
    Object.assign(this, { greets, looks, rest, running: [] });
  }

  wake(face) {
    if (face === this.face) return;
    this.settle();
    this.face = face;
    if (!face || (!isFull() && !frozen)) return;
    const name = this.name = face.querySelector('.animal').dataset.animal;
    if (frozen) {
      this.play(['greet', habitOf(name), 'nod'][frozen - 1], { held: true });
      return;
    }
    if (this.greets) this.play('greet');
    this.wait(0);
  }

  wait(turn) {
    this.timer = setTimeout(() => {
      const list = beats(this.name, this.looks);
      if (document.visibilityState !== 'hidden') this.play(list[turn % list.length]);
      this.wait(turn + 1);
    }, Math.round(GAPS[turn % GAPS.length] * this.rest));
  }

  play(move, { held = false } = {}) {
    if (!isFull() && !held) return;
    const { ms, at, ...parts } = MOVES[move];
    this.running = Object.entries(parts).flatMap(([part, keys]) => {
      const last = keys[keys.length - 1];
      const whole = [...keys[0][0] ? [[0, STILL]] : [], ...keys, ...last[0] < ms ? [[ms, STILL]] : []];
      const frames = whole.map(([time, transform, easing = CURVE]) => ({ offset: time / ms, transform, easing }));
      const names = part === 'eyes' ? ['eye-left', 'eye-right'] : [part];
      return names.map((n) => {
        const target = this.face.querySelector(`.animal-${n}`);
        const animation = target.animate(frames, { duration: ms });
        if (held) { animation.pause(); animation.currentTime = at; }
        return { target, animation };
      });
    });
  }

  // The face that is left glides back from wherever it was.
  settle() {
    clearTimeout(this.timer);
    for (const { target, animation } of this.running) {
      if (animation.playState !== 'running') { if (frozen) animation.cancel(); continue; }
      const { transform } = getComputedStyle(target);
      animation.cancel();
      target.animate([{ transform }, { transform: STILL }], { duration: SETTLE_MS, easing: CURVE });
    }
    this.running = [];
  }

  // The screen is gone.
  stop() {
    clearTimeout(this.timer);
    for (const { animation } of this.running) animation.cancel();
    this.running = [];
    this.face = null;
  }
}
