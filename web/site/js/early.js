// Serial early searcher for the real service: runs at most one background search at a time.
// Triggers:
//   - After Home loads: first Continue watching title, then the next two (3 total).
//   - On a title page: that title, right away and before all others.
//   - While watching: the next episode when 2 minutes are left.
// HTTP 409 search_busy is skipped silently. No DOM in here.
import { deviceAbilities } from './bridge.js';
import { playKey } from './library.js';
import { source } from './source.js';

const POLL_MS = 1500;
const POLL_MAX = 90; // the first list for a title can take the cloud a minute and a half
const FRESH_MS = 150000; // reuse window (< 3 min server cache)
const TITLE_DELAY_MS = 300; // only so that a page passed by costs nothing
const HOME_LIMIT = 3;

export class EarlySearcher {
  constructor() {
    this.queue = [];
    this.running = false;
    this.current = null; // what is being looked up now
    this.gen = 0;
    this.pollTimer = null;
    this.titleTimer = null;
    this.recent = new Map(); // `${profileId}|${playKey}` -> timestamp
    this.homeDone = new Set(); // profileIds queued this session
  }

  keyOf(profileId, route) {
    return `${profileId}|${playKey(route)}`;
  }

  isFresh(fullKey) {
    const at = this.recent.get(fullKey);
    return Boolean(at && Date.now() - at < FRESH_MS);
  }

  enqueue(profileId, route, { front = false } = {}) {
    if (!profileId || !route?.id || source.isDemo || !source.can('play')) return;
    const fullKey = this.keyOf(profileId, route);
    if (this.isFresh(fullKey)) return;
    if (this.queue.some((item) => item.fullKey === fullKey)) return;
    const item = { profileId, route: { id: route.id, s: route.s ?? null, e: route.e ?? null }, fullKey };
    if (front) this.queue.unshift(item);
    else this.queue.push(item);
    if (!this.running) this.pump();
  }

  // After Home is shown: first Continue watching title, then the next two (one at a time).
  queueHome(profileId, routes) {
    if (!profileId || source.isDemo || !source.can('play') || !routes?.length) return;
    const sig = `${profileId}:${routes.slice(0, HOME_LIMIT).map(playKey).join(',')}`;
    if (this.homeDone.has(sig)) return;
    this.homeDone.add(sig);
    for (const route of routes.slice(0, HOME_LIMIT)) {
      this.enqueue(profileId, route);
    }
  }

  // On a title page: that title goes first. The first look for a title can take the cloud half a minute, so what is
  // still being looked up steps back into the line. The service drops it for the new one.
  scheduleTitle(profileId, route) {
    this.cancelTitle();
    if (!profileId || !route?.id || source.isDemo || !source.can('play')) return;
    this.titleTimer = setTimeout(() => {
      this.titleTimer = null;
      const { current } = this;
      const fullKey = this.keyOf(profileId, route);
      if (current?.fullKey === fullKey || this.isFresh(fullKey)) return;
      if (current) {
        this.stop();
        this.queue.unshift(current);
      }
      this.queue = this.queue.filter((item) => item.fullKey !== fullKey);
      this.enqueue(profileId, route, { front: true });
    }, TITLE_DELAY_MS);
  }

  cancelTitle() {
    clearTimeout(this.titleTimer);
    this.titleTimer = null;
  }

  // While watching: the next episode when 2 minutes are left.
  queueNext(profileId, route) {
    this.enqueue(profileId, route, { front: true });
  }

  // Lets go of what is being looked up. The service goes on with it, or drops it for the next one.
  stop() {
    this.gen += 1;
    clearTimeout(this.pollTimer);
    this.pollTimer = null;
    this.running = false;
    this.current = null;
  }

  // Real Play takes priority: stop queueing/polling early searches (the service cancels or joins).
  pauseForPlay() {
    this.cancelTitle();
    this.stop();
    this.queue = [];
  }

  reset() {
    this.pauseForPlay();
    this.recent.clear();
    this.homeDone.clear();
  }

  async pump() {
    if (this.running) return;
    const item = this.queue.shift();
    this.current = item ?? null;
    if (!item) return;
    this.running = true;
    const gen = this.gen;
    try {
      const res = await source.playStart(item.profileId, item.route, {
        early: true,
        refresh: false,
        canPlay: deviceAbilities(),
      });
      if (gen !== this.gen) return;
      if (res.busy) {
        // 409 search_busy: skip it quietly.
        this.running = false;
        this.pump();
        return;
      }
      if (!res.ok) {
        this.running = false;
        return;
      }
      if (res.status === 'ready') {
        this.recent.set(item.fullKey, Date.now());
        this.running = false;
        this.pump();
        return;
      }
      if (res.status === 'searching' && res.playId) {
        this.poll(item, res.playId, gen, 0);
        return;
      }
      this.running = false;
      this.pump();
    } catch {
      this.running = false;
    }
  }

  poll(item, playId, gen, attempt) {
    if (gen !== this.gen || attempt >= POLL_MAX) {
      if (gen === this.gen) {
        this.running = false;
        this.pump();
      }
      return;
    }
    this.pollTimer = setTimeout(async () => {
      if (gen !== this.gen) return;
      const res = await source.playPoll(item.profileId, playId);
      if (gen !== this.gen) return;
      if (res.ok && res.status === 'searching') {
        this.poll(item, playId, gen, attempt + 1);
        return;
      }
      if (res.ok && res.status === 'ready') this.recent.set(item.fullKey, Date.now());
      this.running = false;
      this.pump();
    }, POLL_MS);
  }
}

export const earlySearcher = new EarlySearcher();
