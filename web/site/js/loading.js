// The moment between Play and the player, while a file is being found: the lights go down over the title's picture,
// the viewer's own animal waits along, and one friendly line. The movie then takes over by itself.
// In ?demo=1 driven by Finder; in real mode driven by Player until the picture really moves.
import { artOf } from './art.js';
import { troubleButton } from './diary.js';
import { button, el, icon, logo } from './dom.js';
import { Life, animal, roundFace } from './face.js';
import { tr } from './language.js';
import { playKey, title } from './library.js';
import { CURVE, fadeIn, isNone } from './motion.js';
import { source } from './source.js';
import { store } from './store.js';
import { FetchingView } from './waiting.js';

const LONG_WAIT_MS = 8000;
export const WISHES = [
  { key: 'wish.enjoy', each: true },
  { key: 'wish.comfortable' },
  { key: 'wish.relax' },
  { key: 'wish.popcorn' },
  { key: 'wish.good' },
];

const LEAVE_MS = 450; // as in css/loading.css
const LOGO = { maxW: 620, maxH: 200, area: 62000 };
const PIECES = 4;

const popcorn = () => el('i', { class: 'popcorn' }, icon('popcorn'));

// Each take gives what stands above the words, and what stands at the bottom edge.
const TAKES = {
  // The face in its round colour, large.
  1: (name, _t, colour) => ({ above: [roundFace(name, colour)] }),
  // Only the head, looking up over the bottom edge of the screen at the title.
  2: (name, t) => ({ above: [logo(t, LOGO)], below: el('div', { class: 'wait-peek' }, animal(name, { box: '0 50 400 186', gaze: [0, -7] })) }),
  // The round face, small, with popcorn jumping up behind it.
  3: (name, t, colour) => ({ above: [el('div', { class: 'wait-corn' }, Array.from({ length: PIECES }, popcorn), roundFace(name, colour)), logo(t, LOGO)] }),
};
export const WAITS = Object.keys(TAKES).map(Number);
export const FIRST_WAIT = 2;

// what: movie or episode
function wish(what) {
  const { key, each } = WISHES[store.wishes++ % WISHES.length];
  return tr(each ? `${key}.${what}` : key, { name: store.me.profile.name });
}

class LoadingBase {
  constructor(view, t, word) {
    this.view = view;
    this.title = t;
    this.word = word;
    this.buttons = [];
    this.at = 0;
    this.fetchingView = null;
    this.life = new Life({ greets: false, looks: true });
    const art = artOf(t);
    const backdrop = t.fromService ? art.small : art.large;
    const tall = t.fromService ? art.heroTall : art.tall;
    this.dark = el('div', { class: 'loading-dark' });
    this.scene = el('div', { class: 'loading-scene' });
    this.back = el('button', { type: 'button', class: 'round loading-back', 'aria-label': tr('back'), onclick: () => view.app.back() }, icon('back'));
    this.words = el('div', { class: 'loading-words', role: 'status' });
    this.el = el('section', { class: 'loading' },
      backdrop && el('img', { class: `loading-art${tall ? ' is-tall' : ''}`, src: backdrop, alt: '' }), this.dark, this.scene, this.back);
    this.draw();
  }

  setTitle(t) {
    if (!t) return;
    this.title = t;
    if (this.el.querySelector('.loading-art')) return;
    const art = artOf(t);
    const backdrop = t.fromService ? art.small : art.large;
    const tall = t.fromService ? art.heroTall : art.tall;
    if (backdrop) this.el.prepend(el('img', { class: `loading-art${tall ? ' is-tall' : ''}`, src: backdrop, alt: '' }));
  }

  draw() {
    const { wait } = this.view.app;
    const { animal: faceAnimal, colour } = store.me.profile;
    const { above, below } = TAKES[wait](faceAnimal, this.title, colour);
    this.life.stop();
    this.scene.className = `loading-scene is-wait-${wait}`;
    this.scene.replaceChildren(el('div', { class: 'loading-middle' }, el('div', { class: 'loading-above' }, above), this.words), ...below ? [below] : []);
    this.life.wake(this.scene);
  }

  stopFetching() {
    if (!this.fetchingView) return;
    this.fetchingView.stop();
    this.fetchingView = null;
    this.el.classList.remove('is-fetching');
    this.draw();
  }

  showWaiting() {
    this.stopFetching();
    this.buttons = [];
    this.el.classList.remove('is-none', 'is-long');
    clearTimeout(this.long);
    this.long = setTimeout(() => this.el.classList.add('is-long'), LONG_WAIT_MS);
    this.words.replaceChildren(el('p', { class: 'loading-wish' }, wish(this.word)), el('p', { class: 'loading-note' }, tr('wait.search')));
    this.back.focus({ preventScroll: true });
  }

  // another: takes a version that is ready after all. Without one there is only waiting or stopping.
  showFetching({ since = null, progress = null, another = null } = {}) {
    clearTimeout(this.long);
    this.life.stop();
    this.el.classList.remove('is-none', 'is-long');
    this.el.classList.add('is-fetching');
    this.another = another;
    if (this.fetchingView) {
      this.fetchingView.update({ since, progress });
      this.paintWaysOut();
      return;
    }
    const { animal: faceAnimal, colour } = store.me.profile;
    this.fetchingView = new FetchingView({
      animal: faceAnimal,
      colour,
      word: this.word,
      since,
      progress,
    });
    this.anotherBtn = button(tr('fix.next'), null, { class: 'btn-text wait-another', onclick: () => this.another?.() });
    this.stopBtn = button(tr('wait.fetching.stop'), null, { class: 'btn-text wait-stop', onclick: () => this.view.app.back() });
    this.waysOut = el('div', { class: 'wait-out' });
    this.fetchingView.el.append(this.waysOut);
    this.scene.className = 'loading-scene is-wait-fetching';
    this.scene.replaceChildren(el('div', { class: 'loading-middle' }, this.fetchingView.el));
    this.buttons = [];
    this.paintWaysOut();
  }

  paintWaysOut() {
    const buttons = this.another ? [this.anotherBtn, this.stopBtn] : [this.stopBtn];
    if (buttons.length === this.buttons.length) return;
    const on = this.buttons[this.at];
    this.buttons = buttons;
    this.waysOut.replaceChildren(...buttons);
    this.focus(Math.max(0, buttons.indexOf(on)));
  }

  showFetchingReady() {
    this.fetchingView?.setReady();
  }

  showError(text, buttons) {
    clearTimeout(this.long);
    this.stopFetching();
    const all = [...buttons];
    if (!all.some((b) => b?.classList?.contains('btn-trouble'))) {
      all.push(troubleButton({ screen: 'play', words: text, className: 'btn-text' }));
    }
    this.buttons = all;
    this.el.classList.add('is-none');
    this.words.replaceChildren(el('p', { class: 'loading-wish' }, text), el('div', { class: 'loading-buttons' }, this.buttons));
    fadeIn(this.words);
    if (this.buttons.length) this.focus(0);
  }

  focus(at) {
    this.at = Math.max(0, Math.min(this.buttons.length - 1, at));
    this.buttons.forEach((b, i) => b.classList.toggle('is-focus', i === this.at));
    this.buttons[this.at]?.focus({ preventScroll: true });
  }

  // While waiting there is nothing to press but Back.
  get isWaiting() { return !this.buttons.length; }

  key(name) {
    if (this.isWaiting) return;
    if (name === 'left') this.focus(this.at - 1);
    else if (name === 'right') this.focus(this.at + 1);
    else if (name === 'enter') this.buttons[this.at]?.click();
  }

  fadeOut(host) {
    const node = this.el;
    clearTimeout(this.long);
    this.life.stop();
    if (isNone()) {
      this.fetchingView?.stop();
      this.fetchingView = null;
      node.remove();
      return;
    }
    const moving = globalThis.getComputedStyle ? [this.dark, ...this.scene.querySelectorAll('g, i, div, svg, span')] : [];
    const held = moving.map((part) => { const { opacity, transform } = getComputedStyle(part); return [part, opacity, transform]; });
    this.fetchingView?.stop();
    this.fetchingView = null;
    for (const [part, opacity, transform] of held) Object.assign(part.style, { opacity, transform });
    node.classList.add('is-leaving');
    node.setAttribute('aria-hidden', 'true');
    if (host && node.parentNode !== host) host.append(node);
    node.animate([{ opacity: 1 }, { opacity: 0 }], { duration: LEAVE_MS, easing: CURVE, fill: 'forwards' });
    setTimeout(() => node.remove(), LEAVE_MS);
  }

  close() {
    this.life.stop();
    this.fetchingView?.stop();
    this.fetchingView = null;
    clearTimeout(this.long);
    this.el.remove();
  }
}

// Demo loading screen, driven by the local Finder timer.
class DemoLoading extends LoadingBase {
  constructor(view, route, then) {
    const t = title(route.id);
    super(view, t, t.kind === 'movie' ? 'movie' : 'episode');
    this.then = then;
    this.key_ = playKey(route);
    view.hush();
    view.el.append(this.el);
    this.unwatch = view.app.finder.watch((key) => { if (key === this.key_) this.settle(); });
    if (view.app.finder.state(this.key_) === 'none') this.settle(); else this.search();
  }

  search() {
    this.showWaiting();
    this.view.app.finder.start(this.key_, 'play');
  }

  settle() {
    const state = this.view.app.finder.state(this.key_);
    if (state === 'ready') { this.leave(); return; }
    if (state !== 'none') return;
    this.showError(tr(`wait.none.${this.word}`), [
      button(tr('wait.again'), null, { onclick: () => this.search() }),
      button(tr('back'), null, { onclick: () => this.view.app.back() }),
    ]);
  }

  // The player starts at once. This only fades away on top of it, standing as it was.
  leave() {
    const node = this.el;
    clearTimeout(this.long);
    const moving = globalThis.getComputedStyle ? [this.dark, ...this.scene.querySelectorAll('g, i, div, svg, span')] : [];
    const held = moving.map((part) => { const { opacity, transform } = getComputedStyle(part); return [part, opacity, transform]; });
    this.then();
    if (isNone()) return;
    for (const [part, opacity, transform] of held) Object.assign(part.style, { opacity, transform });
    node.classList.add('is-leaving');
    node.setAttribute('aria-hidden', 'true');
    this.view.el.append(node);
    node.animate([{ opacity: 1 }, { opacity: 0 }], { duration: LEAVE_MS, easing: CURVE, fill: 'forwards' });
    setTimeout(() => node.remove(), LEAVE_MS);
  }

  close() {
    this.unwatch();
    super.close();
  }
}

// Real service loading screen, mounted over Player until the picture really moves.
export class RealLoading extends LoadingBase {
  constructor(view, t, word) {
    super(view, t, word);
    this.isReal = true;
    this.showWaiting();
  }

  reveal() {
    if (this.revealed) return;
    this.revealed = true;
    this.fadeOut(this.view.el);
    if (this.view.loading === this) this.view.loading = null;
  }
}

function begin(view, route, then) {
  if (!source.isDemo) {
    then();
    return;
  }
  const { finder } = view.app;
  const key = playKey(route);
  if (finder.state(key) !== 'none') finder.start(key, 'play');
  if (finder.state(key) === 'ready') { then(); return; }
  closeLoading(view);
  view.loading = new DemoLoading(view, route, then);
}

// Play from a page or a card.
export const play = (view, route) => begin(view, route, () => view.app.go(route));

// Another episode, from inside the player.
export const playInstead = (view, route) => begin(view, route, () => view.app.swap(route));

// Returns true when there was one (demo overlay before playScreen; in real playScreen Back pops the route).
export function closeLoading(view, { force = false } = {}) {
  if (!view.loading) return false;
  if (view.loading.isReal && !force) return false;
  view.loading.close();
  view.loading = null;
  return true;
}
