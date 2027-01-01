// The card at the end of an episode. It counts down to the next one, or asks whether anyone is still there.
import { bar, button, el, watchLoad } from './dom.js';
import { tr } from './language.js';
import { episode, placeOf, title } from './library.js';
import { TIME, riseIn } from './motion.js';

const COUNTDOWN_S = 10; // before the next one plays by itself

const STEADY_MS = 500; // a key that was meant for the player does not move the choice

export class NextCard {
  // route: the next episode. asks: wait for an answer instead of counting.
  // info: optional { name, still } from /api/next (falls back to episode() for demo).
  constructor(route, { asks, go, stop, info = null, countdownSeconds = COUNTDOWN_S }) {
    Object.assign(this, { route, asks, go });
    this.totalSeconds = countdownSeconds > 0 ? countdownSeconds : COUNTDOWN_S;
    this.left = this.totalSeconds;
    const ep = info ?? episode(title(route.id), route.s, route.e) ?? { name: '', still: null };
    const name = ep.name ?? '';
    const still = ep.still ?? null;
    this.line = el('p', { class: 'next-line' });
    this.fill = bar(0);
    this.buttons = [button(tr(asks ? 'next.continue' : 'next.play'), 'play', { onclick: () => go(true) }), button(tr('next.stop'), null, { onclick: stop })];
    const img = still ? watchLoad(el('img', { class: 'art', src: still, alt: '', decoding: 'async', draggable: 'false' })) : null;
    this.el = el('section', { class: 'next', role: 'dialog', 'aria-label': asks ? tr('next.ask') : `${placeOf(route)} ${name}`.trim() },
      el('span', { class: 'face' }, img, !asks && this.fill),
      el('div', { class: 'next-text' }, this.line, el('p', { class: 'next-name' }, name ? `${placeOf(route)}  ${name}` : placeOf(route)), el('div', { class: 'next-buttons' }, this.buttons)));
    this.fresh = true;
    setTimeout(() => { this.fresh = false; }, STEADY_MS);
    this.paint();
    this.move(0);
    riseIn(this.el, { duration: TIME.dialog });
  }

  paint() {
    this.line.textContent = this.asks ? tr('next.ask') : tr('next.in', { n: this.left });
    this.fill.firstChild.style.transform = `scaleX(${(this.totalSeconds - this.left) / this.totalSeconds})`;
  }

  // One second.
  tick() {
    if (this.asks) return;
    this.left -= 1;
    if (this.left > 0) this.paint(); else this.go(false);
  }

  move(at) {
    this.at = at;
    this.buttons.forEach((b, i) => b.classList.toggle('is-focus', i === at));
    this.buttons[at].focus({ preventScroll: true });
  }

  key(name) {
    if (name === 'enter' || name === 'space') this.buttons[this.at].click();
    else if ((name === 'left' || name === 'right') && !this.fresh) this.move(name === 'right' ? 1 : 0);
  }
}
