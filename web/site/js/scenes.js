// What a film shows at the place somebody skips, drags or points to, and when that is. It stands above the knob.
import { el } from './dom.js';

const STEP_S = 10; // the service has one picture for every ten seconds of a film
const AT_ONCE = 3; // a picture that still has to be made takes most of a second, and somebody who skips passes seven places in that time

export class SceneCard {
  // isTimeEnough: the card may be there without a picture. onThere: it came or it went.
  constructor({ isTimeEnough, onThere }) {
    Object.assign(this, { isTimeEnough, onThere, base: null, wanted: null, shown: null, loading: new Map(), asked: 0, answered: 0, isThere: false });
    this.face = el('span', { class: 'scene-face' });
    this.time = el('span', { class: 'scene-time' });
    this.el = el('div', { class: 'scene', 'aria-hidden': 'true' }, this.face, this.time);
  }

  // base: where the pictures of this file are, or null. at: seconds, `words` in words. share: how far along the line, 0 to 1.
  show({ base, at, words, share }) {
    // What still stands there from another file, or from the last time somebody looked, says nothing about this place.
    if (base !== this.base || this.wanted === null) {
      Object.assign(this, { base, shown: null });
      this.loading.clear();
      this.face.replaceChildren();
    }
    this.wanted = Math.round(at / STEP_S) * STEP_S;
    this.time.textContent = words;
    const room = this.el.parentNode.offsetWidth;
    const wide = this.el.offsetWidth;
    const left = Math.max(0, Math.min(room - wide, Math.round(room * share - wide / 2)));
    this.el.style.transform = `translate3d(${left}px, 0, 0)`;
    this.paint();
    this.load();
  }

  // When all are busy the newest place comes next, not every one on the way.
  load() {
    if (!this.base || this.wanted === null || this.wanted === this.shown) return;
    if (this.loading.size >= AT_ONCE || [...this.loading.values()].includes(this.wanted)) return;
    const place = this.wanted;
    const turn = ++this.asked;
    const done = (isHere) => {
      if (!this.loading.delete(picture)) return;
      // An answer to an older question never takes the place of a newer one, nor of the right picture.
      if (turn > this.answered && this.shown !== this.wanted) {
        Object.assign(this, { answered: turn, shown: place });
        if (isHere) this.face.replaceChildren(picture);
        else this.face.replaceChildren();
        this.paint();
      }
      this.load();
    };
    const picture = el('img', { alt: '', draggable: 'false', onload: () => done(true), onerror: () => done(false) });
    this.loading.set(picture, place);
    picture.setAttribute('src', `${this.base}${place}.jpg`);
  }

  hide() {
    this.wanted = null;
    this.loading.clear();
    this.paint();
  }

  paint() {
    const isThere = this.wanted !== null && (this.isTimeEnough || Boolean(this.face.firstChild));
    if (isThere === this.isThere) return;
    this.isThere = isThere;
    this.el.classList.toggle('is-there', isThere);
    this.onThere(isThere);
  }
}
