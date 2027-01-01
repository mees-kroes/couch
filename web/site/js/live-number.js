// The number of a channel, big in the middle of the screen: while that channel is being put on, and while somebody
// types one on the remote. Typed digits show where they lead, and go there by themselves.
import { el } from './dom.js';
import { tr } from './language.js';

const GO_MS = 1500; // nobody types any more: there it goes
const NONE_MS = 1500; // how long "no channel 123" stays
const DIGITS = 4;

export class BigNumber {
  // find(number) gives { line, index, channel }, or null when nobody has it. go(found) puts it on.
  constructor({ find, go }) {
    this.find = find;
    this.go = go;
    this.digits = '';
    this.found = undefined; // undefined: still being looked up
    this.isDue = false;
    this.turn = 0;
    this.timer = null;
    this.shown = null; // the channel that is being put on
    this.big = el('b', { class: 'live-number-big' });
    this.name = el('span', { class: 'live-number-name' });
    this.el = el('div', { class: 'live-number', role: 'status', hidden: true }, this.big, this.name);
  }

  get isTyping() { return this.digits !== ''; }

  show(c) {
    this.shown = c;
    this.paint();
  }

  hide() {
    this.shown = null;
    this.paint();
  }

  paint() {
    const { digits, found, shown } = this;
    this.el.hidden = !digits && !shown;
    if (this.el.hidden) return;
    if (!digits) {
      this.big.textContent = shown.number ?? '';
      this.name.textContent = shown.number ? '' : shown.name;
    } else {
      this.big.textContent = digits;
      this.name.textContent = found ? found.channel.name : found === null ? tr('live.noNumber', { n: digits }) : '';
    }
    this.big.hidden = !this.big.textContent;
    this.el.classList.toggle('is-none', Boolean(digits) && found === null);
  }

  // Returns true when the key was a digit.
  type(key) {
    if (!/^\d$/.test(key)) return false;
    if (this.isDue) {
      if (this.found !== null || key === '0') return true;
      this.cancel();
    }
    if (this.digits.length >= DIGITS || (key === '0' && !this.digits)) return true;
    this.digits += key;
    this.found = undefined;
    this.turn += 1;
    const { turn } = this;
    this.find(Number(this.digits)).then((found) => {
      if (turn !== this.turn) return;
      this.found = found;
      this.paint();
      if (this.isDue) this.leave();
    });
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.enter(), GO_MS);
    this.paint();
    return true;
  }

  // OK goes there at once, or takes "no channel" away once it stands there. Returns true when digits were up.
  enter() {
    if (!this.isTyping) return false;
    if (this.isDue && this.found === null) {
      this.cancel();
      return true;
    }
    clearTimeout(this.timer);
    this.isDue = true;
    if (this.found !== undefined) this.leave();
    return true;
  }

  leave() {
    const { found } = this;
    if (!found) {
      this.timer = setTimeout(() => this.cancel(), NONE_MS);
      return;
    }
    // It only goes once the channel is there: the page that fades away still has it, and the player shows the same one.
    this.go(found);
    this.cancel();
  }

  // Back, or something else took over. Returns true when somebody was typing.
  cancel() {
    if (!this.isTyping) return false;
    clearTimeout(this.timer);
    this.timer = null;
    this.turn += 1;
    this.digits = '';
    this.found = undefined;
    this.isDue = false;
    this.paint();
    return true;
  }
}
