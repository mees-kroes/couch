// A question over the page: a few buttons and nothing else. Arrows choose, OK presses, Back or a click beside it goes one step back.
import { button, el } from './dom.js';
import { keep } from './keep.js';
import { TIME, fadeIn, leave, riseIn, unroll } from './motion.js';

// kind: 'is-row' for a few answers side by side, 'is-list' for one below the other, 'is-menu' for a small menu at `spot`.
// from: what gets the focus back afterwards.
// buttons: [{ label, icon?, on?, act }]. `on` is the answer that counts now, and gets the focus, unless `at` says which one does.
// note: a line under the heading. up(): what Back leads to, when that is not the page itself.
export function openAsk(view, { heading, note, at, up, name = heading, kind = 'is-row', spot, from = view.focusEl ?? document.activeElement, buttons }) {
  closeAsk(view, { immediate: true });
  view.el.querySelectorAll('.ask.is-leaving').forEach((n) => n.remove());
  const nodes = buttons.map(({ label, icon, on, act }) => button(label, icon ?? null, {
    class: `btn-text${on ? ' is-current' : ''}`, 'aria-pressed': on === undefined ? null : String(on), onclick: () => { closeAsk(view); act?.(); },
  }));
  const box = el('div', { class: 'ask-box' }, heading && el('h1', {}, heading), note && el('p', { class: 'ask-note' }, note), el('div', { class: 'ask-buttons' }, nodes));
  const node = el('section', { class: `ask ${kind}`, role: 'dialog', 'aria-modal': 'true', 'aria-label': name }, box);
  node.addEventListener('click', (event) => { if (event.target === node) backAsk(view); });
  // Tab stays among the answers.
  node.addEventListener('keydown', (event) => {
    if (event.key !== 'Tab') return;
    event.preventDefault();
    turn(view, event.shiftKey ? -1 : 1);
  });
  view.ask = { node, nodes, list: kind === 'is-row' ? null : box.querySelector('.ask-buttons'), at: at ?? Math.max(0, buttons.findIndex((b) => b.on)), back: from, up };
  view.liveView?.syncAsleep?.();
  view.el.append(node);
  if (spot) {
    // Beside what it belongs to (or at pointer x/y), and never over an edge of the window.
    const room = view.el.getBoundingClientRect();
    const size = box.getBoundingClientRect();
    const wantedLeft = spot.x != null ? spot.x - room.left : spot.right - room.left - size.width;
    const wantedTop = spot.y != null ? spot.y - room.top : spot.bottom - room.top + 4;
    box.style.left = `${Math.max(8, Math.min(wantedLeft, room.width - size.width - 8))}px`;
    box.style.top = `${Math.max(8, Math.min(wantedTop, room.height - size.height - 8))}px`;
  }
  if (kind === 'is-menu') unroll(box, nodes, { origin: 'top' });
  else if (kind === 'is-list') {
    fadeIn(node, TIME.fade);
    if (view.app?.view === 'phone') unroll(box, nodes, { origin: 'bottom' });
    else { riseIn(box, { duration: TIME.dialog }); unroll(null, nodes); }
  } else {
    fadeIn(node, TIME.fade);
    riseIn(box, { duration: TIME.dialog });
  }
  turn(view, 0);
}

function turn(view, by) {
  const { ask } = view;
  ask.at = Math.max(0, Math.min(ask.nodes.length - 1, ask.at + by));
  const node = ask.nodes[ask.at];
  view.mark(node);
  if (ask.list) ask.list.scrollTop = node.offsetTop - (ask.list.clientHeight - node.offsetHeight) / 2;
}

// Returns true when there was one.
export function closeAsk(view, { immediate = false } = {}) {
  if (!view.ask) return false;
  const { node, back } = view.ask;
  view.ask = null;
  view.liveView?.syncAsleep?.();
  if (immediate) node.remove(); else leave(node);
  view.mark(back);
  if (!immediate) keep.onMenuClosed();
  return true;
}

// One step back: to the question before this one, or to the page. Returns true when there was one.
export function backAsk(view) {
  const up = view.ask?.up;
  if (!closeAsk(view)) return false;
  up?.();
  return true;
}

export function askKey(view, name) {
  const [less, more] = view.ask.list ? ['up', 'down'] : ['left', 'right'];
  if (name === 'back') backAsk(view);
  else if (name === 'enter') view.ask.nodes[view.ask.at].click();
  else if (name === less) turn(view, -1);
  else if (name === more) turn(view, 1);
}
