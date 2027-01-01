// The picture of what is on a channel right now, renewed for as long as it is in view.
// A channel without one gets a calm dark tile with its logo in the middle.
import { channelLogo, el, watchLoad } from './dom.js';
import { livePicture, notePictureGone } from './live-data.js';
import { isFull } from './motion.js';

const SEEN_MS = 30000; // every picture in view
const NEAR_MS = 10000; // the one somebody stands on
const STAND_MS = 600; // running over tiles fetches nothing
const SOFT_MS = 450; // the older picture stays under the new one until that is there
const LATELY_MS = 60000; // a small picture no older than this stands in for the large one
const LATELY_MAX = 48;

const lately = new Map(); // channel -> the small picture of it that was on the screen last

function noteLately(c, url) {
  lately.delete(c.id);
  lately.set(c.id, { url, at: Date.now() });
  if (lately.size > LATELY_MAX) lately.delete(lately.keys().next().value);
}

function seenLately(c) {
  const seen = lately.get(c.id);
  return seen && Date.now() - seen.at < LATELY_MS ? seen.url : null;
}

export function livePic(c, { size = 's' } = {}) {
  const pic = el('span', { class: 'live-pic' });
  pic.live = { id: null, url: null, size };
  showLive(pic, c);
  return pic;
}

// Gives a picture its channel, or the newest picture of the same channel.
export function showLive(pic, c, everyMs = SEEN_MS) {
  const { live } = pic;
  const url = livePicture(c, live.size, everyMs);
  if (live.id === c.id && live.url === url) return;
  const isSame = live.id === c.id && Boolean(pic.querySelector('.live-still'));
  live.id = c.id;
  live.url = url;
  pic.classList.toggle('is-no-pic', !url && !isSame);
  if (!url) {
    if (!isSame) pic.replaceChildren(el('span', { class: 'live-center' }, channelLogo(c)));
    return;
  }
  const next = el('img', { class: 'live-still', alt: '', decoding: 'async', draggable: 'false' });
  watchLoad(next, {
    onLoad: () => {
      if (live.url !== url) {
        next.remove();
        return;
      }
      if (live.size === 's') noteLately(c, url);
      const older = [...pic.children].filter((node) => node !== next);
      if (isFull()) setTimeout(() => older.forEach((node) => node.remove()), SOFT_MS);
      else older.forEach((node) => node.remove());
    },
    onError: () => {
      next.remove();
      if (live.url !== url) return;
      notePictureGone(c);
      live.url = null;
      if (pic.querySelector('.live-still')) return;
      pic.classList.add('is-no-pic');
      pic.replaceChildren(el('span', { class: 'live-center' }, channelLogo(c)));
    },
  });
  next.src = url;
  if (isSame) {
    // Keep at most one already-loaded picture underneath so slow updates never stack more than two.
    const stills = [...pic.querySelectorAll('.live-still')];
    const shown = stills.filter((img) => img.classList.contains('is-loaded')).pop() ?? null;
    for (const img of stills) if (img !== shown) img.remove();
    pic.append(next);
  } else {
    // The small picture somebody just pressed fills the screen at once, the large one comes over it.
    const small = live.size === 'l' ? seenLately(c) : null;
    if (small && small !== url) pic.replaceChildren(el('img', { class: 'live-still is-loaded', alt: '', draggable: 'false', src: small }), next);
    else pic.replaceChildren(next);
  }
}

// Renews the pictures that are in view: all of them every 30 seconds, the one somebody stands on every 10.
export class LivePics {
  constructor() {
    this.pics = new Map(); // picture -> its channel
    this.near = null;
    this.beat = 0;
    this.isAsleep = false; // something lies over the page
    this.standTimer = null;
    this.dueAll = false;
    this.dueNear = false;
    this.timer = setInterval(() => this.tick(), NEAR_MS);
    this.onVisibility = () => {
      if (document.visibilityState === 'hidden' || this.isAsleep) return;
      if (!this.dueAll && !this.dueNear) return;
      const all = this.dueAll;
      this.dueAll = false;
      this.dueNear = false;
      this.renew({ all });
    };
    if (typeof document !== 'undefined' && document.addEventListener) {
      document.addEventListener('visibilitychange', this.onVisibility);
    }
  }

  keep(pic, c) {
    this.pics.set(pic, c);
    showLive(pic, c);
  }

  drop(pic) {
    this.pics.delete(pic);
    if (this.near === pic) this.near = null;
  }

  clear() {
    this.pics.clear();
    this.near = null;
  }

  // Somebody stands on this one now.
  stand(pic) {
    if (this.near === pic) return;
    this.near = pic;
    clearTimeout(this.standTimer);
    this.standTimer = setTimeout(() => {
      if (this.near === pic && this.pics.has(pic) && !this.isAsleep && document.visibilityState !== 'hidden') {
        showLive(pic, this.pics.get(pic), NEAR_MS);
      }
    }, STAND_MS);
  }

  // Asks for the newest picture of everything in view, or only of the one somebody stands on and of those that did not come.
  renew({ all = true } = {}) {
    for (const [pic, c] of this.pics) {
      if (pic === this.near) showLive(pic, c, NEAR_MS);
      else if (all || !pic.live.url) showLive(pic, c);
    }
  }

  tick() {
    if (this.isAsleep) return;
    this.beat += 1;
    if (document.visibilityState === 'hidden') {
      this.dueNear = true;
      if (this.beat % 3 === 0) this.dueAll = true;
      return;
    }
    this.renew({ all: this.beat % 3 === 0 });
  }

  stop() {
    clearInterval(this.timer);
    clearTimeout(this.standTimer);
    if (typeof document !== 'undefined' && document.removeEventListener && this.onVisibility) {
      document.removeEventListener('visibilitychange', this.onVisibility);
    }
    this.clear();
  }
}
