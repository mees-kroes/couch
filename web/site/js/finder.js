// MOCKED. Finding a playable version takes about 20 seconds in the real backend, so it starts early
// and out of sight. Here it is only a timer. No DOM in here, so Node can test it.
const SEARCHES = {
  atStart: 3, // the first Continue watching titles, once a profile is chosen
  otherwise: 1, // a focused card, an open title page, the next episode
};

// Who may push whom aside when the ordinary searches are at their limit.
// Searches made at the start stand apart: they have their own limit and nothing pushes them aside.
const RANK = { focus: 0, opening: 0, next: 1, page: 1, play: 2 };
const START = 'start';

export class Finder {
  // ms() is how long a search takes, finds() whether it finds anything.
  constructor({ ms, finds = () => true, limits = SEARCHES, later = (fn, t) => setTimeout(fn, t), cancel = (t) => clearTimeout(t) }) {
    Object.assign(this, { ms, finds, limits, later, cancel });
    this.jobs = new Map(); // key -> { why, timer }
    this.ready = new Set();
    this.missing = new Set();
    this.watchers = new Set();
  }

  state(key) {
    if (this.ready.has(key)) return 'ready';
    if (this.jobs.has(key)) return 'searching';
    return this.missing.has(key) ? 'none' : 'idle';
  }

  // Returns false when something more important is running. A search that already runs keeps its head start.
  start(key, why) {
    if (this.ready.has(key)) return true;
    const job = this.jobs.get(key);
    if (job) {
      if (job.why !== START && RANK[why] > RANK[job.why]) job.why = why;
      return true;
    }
    const others = [...this.jobs].filter(([, j]) => j.why !== START).sort((a, b) => RANK[a[1].why] - RANK[b[1].why]);
    if (others.length >= this.limits.otherwise) {
      const [weakest, { why: reason }] = others[0];
      if (RANK[why] < RANK[reason]) return false;
      this.stop(weakest);
    }
    this.run(key, why);
    return true;
  }

  // The first few of these at the same time. What is ready is skipped, what already runs is kept.
  startAll(keys) {
    for (const key of keys.slice(0, this.limits.atStart)) {
      if (this.ready.has(key)) continue;
      if (this.jobs.has(key)) this.jobs.get(key).why = START;
      else this.run(key, START);
    }
  }

  run(key, why) {
    this.missing.delete(key);
    const job = { why, timer: null };
    this.jobs.set(key, job);
    const ms = this.ms();
    if (ms > 0) job.timer = this.later(() => this.finish(key), ms);
    else this.finish(key);
  }

  finish(key) {
    this.jobs.delete(key);
    (this.finds() ? this.ready : this.missing).add(key);
    for (const watcher of [...this.watchers]) watcher(key, this.state(key));
  }

  stop(key) {
    this.cancel(this.jobs.get(key).timer);
    this.jobs.delete(key);
  }

  // Stops the running searches that were started for one of these reasons.
  drop(...whys) {
    for (const [key, job] of [...this.jobs]) if (whys.includes(job.why)) this.stop(key);
  }

  // Stops everything else and looks for this one title. Without a key, stops everything.
  only(key) {
    for (const other of [...this.jobs.keys()]) if (other !== key) this.stop(other);
    if (key === undefined) return;
    if (this.jobs.has(key)) this.jobs.get(key).why = 'opening';
    else this.start(key, 'opening');
  }

  // What was asked for by Play carries on quietly for the page that is still open.
  relax() { for (const job of this.jobs.values()) if (job.why === 'play') job.why = 'page'; }

  // Something that is already playing has a version.
  mark(key) {
    if (this.jobs.has(key)) this.stop(key);
    this.ready.add(key);
  }

  forget(key) {
    this.ready.delete(key);
    this.missing.delete(key);
  }

  reset() {
    this.only();
    this.ready.clear();
    this.missing.clear();
  }

  watch(fn) {
    this.watchers.add(fn);
    return () => this.watchers.delete(fn);
  }
}
