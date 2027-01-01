// The parts of an episode: what is skipped by itself, what gets a button, and what stays because somebody wants to see it. No DOM in here.
// Ads always go by themselves. The intro does so from the second episode of a show on. A recap and a preview only get a button.
// Whoever goes back into a part by hand is never thrown out of it again.
import { overAt } from './library.js';
import { source } from './source.js';

const BY_BUTTON = ['recap', 'intro', 'preview'];
// Somebody wrote the times down from their own copy. When the credits end this many seconds from the end of this copy,
// it is another cut, or something still comes after them.
const CUT_S = 20;

export class Parts {
  // begun: this person has watched another episode of the show before.
  // parts: explicit list from the real service [{ kind, start, end }] in seconds (optional; falls back to demo).
  constructor(route, total, { begun = false, parts = null, skipped = null, wanted = null } = {}) {
    this.total = total;
    this.begun = begun;
    if (Array.isArray(parts)) {
      this.list = parts
        .filter((p) => p && Number.isFinite(p.start) && Number.isFinite(p.end) && p.end > p.start)
        .map((p) => ({
          kind: p.kind === 'ads' ? 'ad' : p.kind,
          start: Math.max(0, Math.min(total || p.end, p.start)),
          end: total ? Math.min(total, p.end) : p.end,
        }))
        .filter((p) => p.end > p.start)
        .sort((a, b) => a.start - b.start);
      const credits = parts.find((p) => p?.kind === 'credits' && p.end > p.start);
      const preview = credits && parts.find((p) => p?.kind === 'preview' && Math.abs(p.start - credits.end) < 2);
      const late = total && credits ? total - (preview ?? credits).end : 0;
      // In another cut nothing of the story may be lost: the intro only gets a button and the episode is over at its very end.
      this.isOtherCut = Math.abs(late) > CUT_S;
      this.over = total && credits && !this.isOtherCut ? credits.start + Math.max(0, late) : total;
    } else {
      const known = source.demo?.partsIn(route, total) ?? [];
      const over = overAt(route.id, total);
      const after = known.find((p) => p.start > over)?.start ?? total;
      this.list = [...known, ...over < total ? [{ kind: 'credits', start: over, end: after }] : []].sort((a, b) => a.start - b.start);
      this.isOtherCut = false;
      this.over = over;
    }
    // The list is made again when the real length is known, and what somebody chose stays chosen.
    const again = (old) => new Set(this.list.filter((p) => [...old ?? []].some((q) => q.kind === p.kind && Math.abs(q.start - p.start) < 1)));
    this.skipped = again(skipped);
    this.wanted = again(wanted); // parts that somebody chose to see
  }

  at(sec) { return this.list.find((p) => sec >= p.start && sec < p.end) ?? null; }

  byItself(part) { return part.kind === 'ad' || (part.kind === 'intro' && this.begun && !this.isOtherCut); }

  // Somebody moved from one second to another by hand.
  landed(from, to) {
    const part = this.at(to);
    if (part && this.byItself(part) && (to < from || this.skipped.has(part))) this.wanted.add(part);
  }

  // While playing: the part to skip now, or null.
  toSkip(sec) {
    const part = this.at(sec);
    if (!part || !this.byItself(part) || this.wanted.has(part)) return null;
    this.skipped.add(part);
    return part;
  }

  // The part that a button can skip here, or null.
  toOffer(sec) {
    const part = this.at(sec);
    return part && (BY_BUTTON.includes(part.kind) || part.kind === 'ad') && (!this.byItself(part) || this.wanted.has(part)) ? part : null;
  }

  // The whole episode in pieces, for the time line.
  get pieces() {
    if (!this.total) return [];
    const cuts = [...new Set([0, ...this.list.flatMap((p) => [p.start, p.end]), this.total])].sort((a, b) => a - b);
    return cuts.slice(1).map((end, i) => ({ start: cuts[i], end }));
  }
}
