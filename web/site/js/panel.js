// A menu over the player. Both of them look and work the same: short lines that never scroll, the present choice marked,
// and "Not right?" at the end, which opens one page deeper. A choice shows at once and the menu stays; Back closes it.
import { button, el, icon } from './dom.js';
import { tr } from './language.js';
import { unroll } from './motion.js';

// A line to press. parts are its words, on marks the present choice, more shows a right chevron.
export function choice(parts, { on, more, kind = '', disabled, act } = {}) {
  return el('button', { type: 'button', class: `choice ${kind}`, 'aria-pressed': on === undefined ? null : String(on), disabled, onclick: act },
    el('span', { class: 'choice-words' }, parts), on ? icon('check') : more ? icon('next') : null);
}

// A line with a name and a few small things beside it.
export const steps = (name, nodes) => el('div', { class: 'panel-steps', role: 'group', 'aria-label': name }, el('span', { class: 'panel-name' }, name), el('div', { class: 'panel-few' }, nodes));
// name: what it is called aloud, for a label that is no word.
export const step = (label, { on, act, kind = '', name = null }) => button(label, null, { 'aria-label': name, 'aria-pressed': on === undefined ? null : String(on), class: `${kind}${on ? ' is-current' : ''}`, onclick: act });

export class Panel {
  // make() returns { title, note?, columns: [{ name?, lines }], start? }, fresh each time something changed.
  // start: the column that has the focus first.
  constructor({ id, make, mark, close, place }) {
    Object.assign(this, { id, mark, close, place });
    this.pages = [{ make, at: null }];
    this.el = el('section', { class: `panel panel-${id}`, role: 'dialog' });
    // Where the mouse or Tab went is where the arrows go on.
    for (const type of ['click', 'focusin']) this.el.addEventListener(type, (event) => this.pressed(event.target.closest?.('button')), true);
  }

  get page() { return this.pages[this.pages.length - 1]; }

  open(make) {
    this.pages.push({ make, at: null });
    this.draw({ animate: true });
  }

  // One page back, or away from the first one.
  back() {
    if (this.pages.length === 1) { this.close(); return; }
    this.pages.pop();
    this.draw({ animate: true });
  }

  draw({ animate = false } = {}) {
    const { title, note, columns, start = 0 } = this.page.make();
    const deep = this.pages.length > 1;
    this.el.setAttribute('aria-label', title);
    this.el.classList.toggle('is-wide', columns.length > 1);
    this.el.classList.toggle('is-deep', deep);
    const header = deep ? el('header', { class: 'panel-top' },
      el('button', { type: 'button', class: 'round panel-back', 'aria-label': tr('back'), onclick: () => this.back() }, icon('back')),
      el('div', {}, el('h2', {}, title), note && el('p', { class: 'panel-note', role: 'status' }, note))) : null;
    this.el.replaceChildren(
      ...header ? [header] : [],
      el('div', { class: 'panel-columns' }, columns.map(({ name, lines }) => el('div', { class: 'panel-column', role: name && 'group', 'aria-label': name },
        name && el('h3', {}, name), lines.filter(Boolean).map((line) => el('div', { class: 'panel-line' }, line))))));
    this.columns = [...this.el.querySelectorAll('.panel-column')].map((column) => [...column.querySelectorAll('.panel-line')]
      .map((line) => [...line.querySelectorAll('button')].filter((b) => !b.hasAttribute('disabled'))).filter((line) => line.length));
    this.place?.();
    const at = this.standsAt(this.page.stay) ?? this.page.at ?? this.chosen(start);
    this.go(...at);
    if (animate) unroll(this.pages.length === 1 ? this.el : null, [...this.el.querySelectorAll('.panel-line')], { origin: 'bottom' });
  }

  chosen(column) {
    const isOn = (b) => b.classList.contains('choice') && b.getAttribute('aria-pressed') === 'true';
    const row = this.columns[column].findIndex((line) => line.some(isOn));
    return [column, Math.max(0, row), 0];
  }

  // The place of a button that keeps the focus, whatever comes or goes around it.
  standsAt(stay) {
    let at = null;
    if (stay) this.columns.forEach((lines, c) => lines.forEach((line, y) => line.forEach((b, x) => { if (b.dataset.stay === stay) at = [c, y, x]; })));
    return at;
  }

  go(column, row, col) {
    const lines = this.columns[column];
    if (!lines?.length) return;
    const y = Math.max(0, Math.min(lines.length - 1, row));
    const x = Math.max(0, Math.min(lines[y].length - 1, col));
    this.stand([column, y, x]);
    this.mark(lines[y][x]);
  }

  stand([c, y, x]) {
    this.page.at = [c, y, x];
    this.page.stay = this.columns[c][y][x].dataset.stay ?? null;
  }

  pressed(node) {
    this.columns.forEach((lines, c) => lines.forEach((line, y) => { if (line.includes(node)) this.stand([c, y, line.indexOf(node)]); }));
  }

  key(name) {
    if (!this.page.at) return;
    const [c, y, x] = this.page.at;
    if (name === 'up') this.go(c, y - 1, x);
    else if (name === 'down') this.go(c, y + 1, x);
    else if (name === 'left') { if (x > 0) this.go(c, y, x - 1); else if (c > 0) this.go(c - 1, y, Infinity); }
    else if (name === 'right') { if (this.columns[c][y][x + 1]) this.go(c, y, x + 1); else this.go(c + 1, y, 0); }
    else if (name === 'enter' || name === 'space') this.columns[c][y][x].click();
  }
}
