// "Who's watching": the people and nothing else. The face of whoever is selected is alive, the others stay still.
// A few people stand side by side, with the last one first and ready to continue. A big household is a photo in the
// middle of the screen: everybody by name, big, and always in the same place, with the last one selected.
import { artOf } from './art.js';
import { el, ourName } from './dom.js';
import { Life, roundFace } from './face.js';
import { tr } from './language.js';
import { title } from './library.js';
import { CURVE, isNone } from './motion.js';
import { backdropTitle, openingOrder } from './session.js';
import { store } from './store.js';

const LEAVE_MS = 420;
const SIDE_BY_SIDE_MAX = 4;
const PHOTO_LINE_MAX = 6;

// As few lines as look good, all about equally long: seven people are four and three, never six and a lonely one.
export function photoLines(people) {
  const count = Math.max(people.length > 5 ? 2 : 1, Math.ceil(people.length / PHOTO_LINE_MAX));
  const lines = [];
  let at = 0;
  for (let left = count; left > 0; left -= 1) {
    const end = at + Math.ceil((people.length - at) / left);
    lines.push(people.slice(at, end));
    at = end;
  }
  return lines;
}

// The main page is there at once and takes the keys. This only fades away on top of it, while the chosen face nods.
function leave(app, node, chosen) {
  const { ui } = app;
  if (isNone() || app.isOpening) return;
  const life = new Life({ greets: false });
  node.classList.add('is-leaving');
  node.setAttribute('aria-hidden', 'true');
  node.setAttribute('inert', '');
  chosen.classList.add('is-focus');
  ui.el.append(node);
  life.face = chosen;
  life.play('nod');
  node.animate([{ opacity: 1 }, { opacity: 0 }], { duration: LEAVE_MS, easing: CURVE, fill: 'forwards' });
  setTimeout(() => { life.stop(); node.remove(); }, LEAVE_MS);
}

// life: keeps the selected face alive. lines: the buttons as they stand. first: the button that is selected at the start.
export function opening(app) {
  const { session } = app;
  const back = title(backdropTitle(session, Date.now()));
  const backSrc = back ? (back.fromService ? artOf(back).small : artOf(back).large) : null;
  const isPhoto = store.people.length > SIDE_BY_SIDE_MAX;
  const byId = new Map(store.people.map((p) => [p.id, p]));
  const people = isPhoto
    ? [...store.people].sort((a, b) => a.name.localeCompare(b.name))
    : openingOrder(session, store.people.map((p) => p.id)).map((id) => byId.get(id)).filter(Boolean);
  const buttons = people.map((p) => {
    const last = p.id === session?.profileId;
    const button = el('button', { type: 'button', class: `person${last ? ' person-last' : ''}`, onclick: () => { app.choose(p.id); leave(app, node, button); } },
      roundFace(p.animal, p.colour), el('span', { class: 'person-name' }, last && !isPhoto ? tr('who.continue', { name: p.name }) : p.name));
    return button;
  });
  const lines = isPhoto ? photoLines(buttons) : [buttons];
  const node = el('section', { class: `opening${isPhoto ? ' is-photo' : ''}`, 'data-lines': String(lines.length) },
    backSrc && el('img', { class: 'opening-art', src: backSrc, alt: '' }),
    backSrc && el('div', { class: 'opening-shade' }),
    ourName(),
    el('div', { class: 'opening-people' }, el('h1', {}, tr('who.title')),
      el('div', { class: 'people' }, lines.map((line) => el('div', { class: 'people-line' }, line)))));
  return { node, buttons, lines, life: new Life(), first: buttons.find((b) => b.classList.contains('person-last')) ?? buttons[0] ?? null };
}
