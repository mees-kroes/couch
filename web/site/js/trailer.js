// One muted YouTube trailer in one slot, made to feel like the still coming alive.
// It lies unseen under the still until the video really runs, and leaves again before YouTube's end cards.
// The player reports its state with postMessage, so no script from another host is needed.
import { calm, el } from './dom.js';
import { tr } from './language.js';
import { isTizen4 } from './motion.js';

const HOST = 'https://www.youtube-nocookie.com';
const GIVE_UP_MS = 9000;
const STEADY_S = 4; // seconds of video before it may be seen: YouTube's own pause button and line lie over the first 3.6
const ASKED_S = 1; // somebody who pressed the button for it should not wait: only no spinner or first frame
const BLIND_S = 1.5; // this much later without news about the time
const END_CARDS_S = 20; // YouTube may lay its own cards over the last seconds
const FADE_MS = 450; // the still needs this long to cover the video again
const PLAYING = 1;
const ENDED = 0;
const ERRORS = {
  2: 'YouTube does not know this video',
  5: 'the player had an error',
  100: 'the video was removed or is private',
  101: 'the owner does not allow embedding',
  150: 'the owner does not allow embedding',
  153: 'YouTube got no referrer from this page',
};
const STATES = { '-1': 'not started', 2: 'paused', 3: 'buffering', 5: 'waiting' };

// For the preview bar: idle, loading, playing or failed, with a reason.
let report = () => {};
export const watchTrailer = (fn) => { report = fn; };

export class Trailer {
  // onChange(true) when the video may be seen, onChange(false) when the still must return.
  // onRun('on' | 'off' | 'failed') as soon as it is asked for, for a button that starts and stops it.
  constructor(slot, onChange, onRun = () => {}) {
    this.slot = slot;
    this.onChange = onChange;
    this.onRun = onRun;
    this.frame = null;
    this.playing = this.seen = false;
    this.listen = (event) => this.receive(event);
    this.blocked = (event) => {
      if (/^(frame|child|default)-src/.test(event.violatedDirective)) this.fail('blocked by this site’s security policy');
    };
  }

  // asked: the viewer pressed a button for it, so it may move on a device that asks for reduced motion.
  start(key, { asked = false } = {}) {
    this.stop();
    if (!key) { report('idle', 'no official trailer for this title'); return; }
    if (isTizen4()) { report('idle', 'no trailers on Tizen 4'); return; }
    if (calm() && !asked) { report('idle', 'this device asks for reduced motion'); return; }
    const query = new URLSearchParams({
      autoplay: 1, mute: 1, controls: 0, playsinline: 1, rel: 0, disablekb: 1, fs: 0, iv_load_policy: 3, enablejsapi: 1,
      origin: location.origin,
    });
    this.frame = el('iframe', {
      src: `${HOST}/embed/${encodeURIComponent(key)}?${query}`,
      title: tr('trailer.off'),
      allow: 'autoplay; encrypted-media',
      // YouTube refuses to play when it gets no referrer at all.
      referrerpolicy: 'strict-origin-when-cross-origin',
      tabindex: '-1',
    });
    this.heard = null;
    this.time = this.length = 0;
    this.from = asked ? ASKED_S : STEADY_S;
    addEventListener('message', this.listen);
    document.addEventListener('securitypolicyviolation', this.blocked);
    this.frame.addEventListener('load', () => {
      const hello = () => this.send({ event: 'listening', id: 1, channel: 'widget' });
      hello();
      clearInterval(this.hello);
      this.hello = setInterval(hello, 300);
    });
    this.limit = setTimeout(() => this.fail(this.heard === null
      ? 'no answer from YouTube in 9 seconds'
      : `YouTube answered but did not play (${STATES[this.heard] ?? 'no state'})`), GIVE_UP_MS);
    report('loading');
    this.slot.replaceChildren(this.frame);
    this.onRun('on');
  }

  send(message) { this.frame?.contentWindow?.postMessage(JSON.stringify(message), HOST); }

  receive(event) {
    if (event.origin !== HOST || event.source !== this.frame?.contentWindow) return;
    let data;
    try { data = JSON.parse(event.data); } catch { return; }
    if (this.heard === null) {
      this.heard = 'none';
      clearInterval(this.hello);
      // Autoplay is in the address already. Asking again helps browsers that ignored it.
      for (const func of ['mute', 'playVideo']) this.send({ event: 'command', func, args: [] });
    }
    if (data?.event === 'onError') { this.fail(ERRORS[data.info] ?? 'unknown error', data.info); return; }
    const state = data?.event === 'onStateChange' ? data.info : data?.info?.playerState;
    if (state !== undefined) this.heard = state;
    if (state === ENDED) { this.stop(); return; }
    if (state === PLAYING && !this.playing) {
      clearTimeout(this.limit);
      this.playing = true;
      report('playing');
      this.steady = setTimeout(() => this.reveal(), (this.from + BLIND_S) * 1000);
    }
    this.time = data?.info?.currentTime ?? this.time;
    this.length = data?.info?.duration ?? this.length;
    if (this.playing && this.time >= this.from) this.reveal();
    if (this.seen && this.length && this.length - this.time < Math.min(END_CARDS_S, this.length / 4)) this.stop();
  }

  reveal() {
    clearTimeout(this.steady);
    if (this.seen) return;
    this.seen = true;
    this.onChange(true);
  }

  fail(reason, code) {
    this.stop();
    this.onRun('failed');
    report('failed', Number.isInteger(code) ? `${reason} (${code})` : reason);
  }

  // The still fades back over the video, which runs on underneath until it is covered.
  stop() {
    clearInterval(this.hello);
    clearTimeout(this.limit);
    clearTimeout(this.steady);
    removeEventListener('message', this.listen);
    document.removeEventListener('securitypolicyviolation', this.blocked);
    const { frame, seen } = this;
    if (!frame) return;
    this.frame = null;
    this.playing = this.seen = false;
    report('idle');
    this.onRun('off');
    if (!seen) { frame.remove(); return; }
    this.onChange(false);
    setTimeout(() => frame.remove(), FADE_MS);
  }

  // At once, for a screen that goes away.
  drop() {
    this.stop();
    this.slot.replaceChildren();
  }
}
