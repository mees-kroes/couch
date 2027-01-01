// "Pick for me": one title at a time, and nothing to choose from. Shared by every view.
import { picks, title } from './library.js';
import { store } from './store.js';

export class Picks {
  // stayed: the title that was on the screen when the viewer left. A fresh visit goes on after the last one shown.
  // items: explicit list from the service; falls back to the demo picker when omitted.
  constructor(stayed, items = null) {
    const { profile, progress, pick } = store.me;
    this.list = (items ? [...items] : picks(profile, progress)).filter((t) => !store.isTitleDisliked(t.id));
    const here = stayed ? (this.list.find((t) => t.id === stayed) ?? title(stayed)) : null;
    if (here && !this.list.some((t) => t.id === here.id)) this.list.unshift(here);
    this.at = here ? this.list.findIndex((t) => t.id === here.id) : this.list.findIndex((t) => t.id === pick);
    if (!this.list.length) { this.at = 0; this.steps = 0; return; }
    if (here) this.remember(); else this.turn(1);
    this.steps = 0;
  }

  get title() { return this.list[this.at] ?? null; }

  // Updates upcoming picks after background renewal without moving the title currently shown.
  merge(fresh) {
    if (!Array.isArray(fresh) || !fresh.length) return false;
    const clean = fresh.filter((t) => !store.isTitleDisliked(t.id));
    if (!clean.length) return false;
    if (!this.list.length) {
      this.list = [...clean];
      this.at = 0;
      this.steps = 0;
      this.remember();
      return true;
    }
    const kept = this.list.slice(0, this.at + 1);
    const seen = new Set(kept.map((t) => t.id));
    const freshById = new Map(clean.map((t) => [t.id, t]));
    const updatedKept = kept.map((t) => freshById.get(t.id) ?? t);
    const rest = clean.filter((t) => !seen.has(t.id));
    this.list = [...updatedKept, ...rest];
    return false;
  }

  // Right goes round and round. Left goes back to where this visit began, then returns false.
  turn(dir) {
    if (!this.list.length) return false;
    if (dir < 0 && !this.steps) return false;
    this.steps += dir;
    this.at = (this.at + dir + this.list.length) % this.list.length;
    this.remember();
    return true;
  }

  // Removes a title (e.g. "Not for me") and moves immediately to the next pick. Returns snapshot for Undo/rollback.
  remove(id) {
    const idx = this.list.findIndex((t) => t.id === id);
    if (idx < 0) return null;
    const [removed] = this.list.splice(idx, 1);
    if (!this.list.length) {
      this.at = 0;
      this.steps = 0;
      store.me.pick = null;
      return { title: removed, at: idx };
    }
    if (idx < this.at) this.at -= 1;
    else if (this.at >= this.list.length) this.at = 0;
    this.remember();
    return { title: removed, at: idx };
  }

  // Restores a removed pick (on Undo or refusal rollback) and shows it again.
  restore(t, at = 0) {
    if (!t) return;
    const existing = this.list.findIndex((item) => item.id === t.id);
    if (existing >= 0) {
      this.at = existing;
    } else {
      const pos = Math.max(0, Math.min(at, this.list.length));
      this.list.splice(pos, 0, t);
      this.at = pos;
    }
    this.remember();
  }

  remember() { if (this.title) store.me.pick = this.title.id; }
}
