// The big area at the top of the TV and desktop views. It shows one title at a time.
// Focus has to rest before anything changes, so fast scrolling never flashes pictures.
import { artOf } from './art.js';
import { el, fitWords, paintTrailer } from './dom.js';
import { tr } from './language.js';
import { TIME, fadeIn, isNone } from './motion.js';
import { Trailer } from './trailer.js';

const REST_MS = 260;
const TRAILER_MS = 3000;

export class Stage {
  // onTrailer(title) when its trailer starts to play, onTrailer(null) when focus moves on.
  // may(): whether resting on a title may start its trailer. Otherwise only the Trailer button does.
  constructor({ onTrailer = () => {}, may = () => false, view = null } = {}) {
    Object.assign(this, { onTrailer, may, viewKind: view });
    this.layers = [0, 1].map(() => el('img', { class: 'stage-art', alt: '', decoding: 'async', draggable: 'false' }));
    this.video = el('div', { class: 'picture-video' });
    this.picture = el('div', { class: 'picture' }, this.video, this.layers);
    this.info = el('div', { class: 'stage-info' });
    this.line = el('div', { class: 'stage-line' });
    this.actions = el('div', { class: 'stage-actions' });
    this.more = el('div', { class: 'stage-more' });
    this.dots = el('div', { class: 'stage-dots' });
    // The video lies under the still, in the same place. It shows when the still fades out.
    this.el = el('section', { class: 'stage' },
      this.picture,
      this.text = el('div', { class: 'stage-text' }, this.info, this.line, this.actions, this.more, this.dots));
    this.front = 0;
    this.view = null; // what focus asks for
    this.shown = null; // the key of what is on screen
    this.src = null;
    this.trailer = new Trailer(this.video, (on) => {
      this.el.classList.toggle('is-trailer', on);
      if (on) this.onTrailer(this.view.title);
    }, (state) => paintTrailer(this.actions.querySelector('.btn-trailer'), state));
  }

  // view: { key, title, info(), line?(), actions?(), more?(), dots?, still? }
  show(view, { now = false } = {}) {
    if (view.key === this.view?.key) {
      // The same title, but the page may have been renewed with new buttons: never leave the old ones on the screen.
      this.view = view;
      if (this.shown === view.key) this.putActions(view);
      return;
    }
    this.view = view;
    this.cancel();
    this.trailer.stop();
    this.onTrailer(null);
    if (now) this.commit(view, true);
    else this.pause = setTimeout(() => this.commit(this.view, false), REST_MS);
  }

  cancel() {
    clearTimeout(this.pause);
    clearTimeout(this.wait);
  }

  // Stands still under another layer: the picture stays, the trailer does not.
  freeze() {
    this.frozen = true;
    this.rest();
  }

  rest() {
    this.cancel();
    this.trailer.stop();
  }

  // For the Trailer button.
  toggleTrailer() {
    clearTimeout(this.wait);
    if (this.trailer.frame) this.trailer.stop();
    else this.trailer.start(this.view.title.trailer, { asked: true });
  }

  async commit(view, now) {
    const art = view.title ? artOf(view.title, { view: this.viewKind, pick: Boolean(view.pick) }) : { large: null, heroTall: false, preFaded: false };
    const src = art.large;
    const tall = art.heroTall;
    const turn = this.turn = (this.turn ?? 0) + 1;
    if (now) this.write(view);
    this.picture.classList.toggle('is-pre-faded', Boolean(art.preFaded));
    if (src !== this.src) {
      clearTimeout(this.clean);
      if (!src) {
        this.src = null;
        for (const img of this.layers) img.classList.remove('is-on');
        this.clean = setTimeout(() => { for (const img of this.layers) if (!img.classList.contains('is-on')) img.removeAttribute('src'); }, TIME.stage + 80);
      } else {
        const next = this.layers[1 - this.front];
        next.src = src;
        next.classList.toggle('is-tall', tall);
        await next.decode().catch(() => {});
        if (turn !== this.turn || this.view?.key !== view.key) return;
        view = this.view;
        this.src = src;
        next.classList.add('is-on');
        this.layers[this.front].classList.remove('is-on');
        this.front = 1 - this.front;
        // Keep one large picture in memory once the crossfade is over.
        this.clean = setTimeout(() => this.layers[1 - this.front].removeAttribute('src'), TIME.stage + 80);
      }
    }
    if (!now) this.write(view);
    this.shown = view.key;
    if (!this.may() || !view.title || view.still || this.frozen || isNone() || this.trailer.frame) return;
    clearTimeout(this.wait);
    this.wait = setTimeout(() => { if (!this.trailer.frame) this.trailer.start(view.title.trailer); }, now ? TRAILER_MS : TRAILER_MS - REST_MS);
  }

  write(view) {
    this.info.replaceChildren(...view.info());
    // Without a sentence the logo takes over its place, so the button stands still from one card to the next.
    const line = view.line?.() ?? [];
    this.line.hidden = !view.line;
    this.line.replaceChildren(...line);
    this.text.classList.toggle('has-no-line', Boolean(view.line) && !line.length);
    this.more.replaceChildren(...view.more?.() ?? []);
    this.text.querySelectorAll('.synopsis').forEach(fitWords);
    this.putActions(view);
    this.dots.hidden = !view.dots;
    if (view.dots) {
      // With a mouse the dots can be pressed. On the TV they only show the place.
      const { count, at, pick } = view.dots;
      this.dots.replaceChildren(...Array.from({ length: count }, (_, i) => el(pick ? 'button' : 'i', {
        class: i === at ? 'is-on' : '', type: pick && 'button', 'aria-label': pick && tr('of', { n: i + 1, count }), onclick: pick && (() => pick(i)),
      })));
    }
    fadeIn(this.info);
    fadeIn(this.line);
    fadeIn(this.more);
  }

  putActions(view) {
    this.actions.hidden = !view.actions;
    if (!view.actions) return;
    const next = view.actions();
    const now = this.actions.children;
    if (next.length !== now.length || next.some((node, i) => node !== now[i])) this.actions.replaceChildren(...next);
  }

  clear() {
    this.view = this.shown = this.src = null;
    clearTimeout(this.clean);
    this.rest();
    this.trailer.drop();
    this.onTrailer(null);
    this.picture.classList.remove('is-pre-faded');
    for (const img of this.layers) { img.classList.remove('is-on'); img.removeAttribute('src'); }
    this.info.replaceChildren();
    this.line.replaceChildren();
    this.more.replaceChildren();
    this.line.hidden = this.actions.hidden = this.dots.hidden = true;
  }
}
