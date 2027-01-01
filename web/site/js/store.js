// Session state in memory for the active household and its people.
// Populated from the real service (source.js) or from the sample (?demo=1 via demo.js).
import { readOptions } from './options.js';
import { isAheadOfService } from './places.js';

const people = new Map();
let order = [];
let demoHousehold = null;

const emptyPerson = () => ({
  profile: { id: '', name: '', animal: 'fox', colour: 'own', avatar: 'assets/avatars/fox.svg', face: null },
  saved: [],
  savedChannels: [],
  watchedChannels: new Map(),
  progress: new Map(),
  options: readOptions(),
  watched: new Map(),
  watchedTitles: new Set(),
  dislikedTitles: new Set(),
  pick: null,
});

export const store = {
  profileId: null,
  query: '',
  genre: null,
  mixed: false, // the preview bar (?demo=1) pretends that some pictures are missing
  wishes: 0, // how many the loading screen has said
  unattended: 0, // episodes that began by themselves since the last press of any button
  player: { volume: 1, muted: false },
  // Files for watching (?demo=1). All of it is about one movie or episode, and lasts as long as the page.
  playing: new Map(), // which file somebody ended up with
  refused: new Set(), // tried and not right
  broken: new Set(), // did not start
  quality: null, // the quality somebody chose last
  household: null,
  code: '', // what was typed so far to connect this device

  // Populates the store from the real service's /api/profiles list.
  setProfiles(list) {
    demoHousehold = null;
    const nextOrder = [];
    const seen = new Set();
    for (const p of list ?? []) {
      nextOrder.push(p.id);
      seen.add(p.id);
      const prev = people.get(p.id);
      if (prev) {
        prev.profile = p;
        if (p.options) prev.options = p.options;
      } else {
        people.set(p.id, {
          profile: p,
          saved: [],
          savedChannels: [],
          watchedChannels: new Map(),
          progress: new Map(),
          options: p.options ?? readOptions(),
          watched: new Map(),
          watchedTitles: new Set(),
          dislikedTitles: new Set(),
          pick: null,
        });
      }
    }
    for (const id of [...people.keys()]) if (!seen.has(id)) people.delete(id);
    order = nextOrder;
  },

  // Minimal profile entry when starting without internet and no cached /api/profiles yet.
  ensureOfflineProfile(id, language = null) {
    if (!id || people.has(id)) return;
    people.set(id, {
      profile: { id, name: '', animal: 'fox', colour: 'own', avatar: 'assets/avatars/fox.svg', face: null },
      saved: [],
      savedChannels: [],
      watchedChannels: new Map(),
      progress: new Map(),
      options: readOptions(language ? { language } : undefined),
      watched: new Map(),
      watchedTitles: new Set(),
      dislikedTitles: new Set(),
      pick: null,
    });
    if (!order.includes(id)) order.push(id);
  },

  // Clears all profile state (e.g. on 401 or disconnect).
  clearProfiles() {
    people.clear();
    order = [];
    demoHousehold = null;
    this.profileId = null;
    this.household = null;
  },

  // Populates the store from the sample data (?demo=1).
  loadDemo(profiles, householdLookup) {
    demoHousehold = householdLookup;
    people.clear();
    order = [];
    for (const p of profiles) {
      order.push(p.id);
      people.set(p.id, {
        profile: { ...p, colour: p.colour ?? 'own', face: p.face ?? null },
        saved: [...p.saved],
        savedChannels: [...(p.savedChannels ?? [])],
        watchedChannels: new Map(p.watchedChannels ?? []),
        progress: new Map(p.continue.map(({ id, ...rest }) => [id, rest])),
        options: readOptions(),
        watched: new Map(p.continue.filter((x) => x.s).map(({ id, s, e }) => [id, new Set([...Array(e - 1).keys()].map((i) => `${s}/${i + 1}`).concat(s > 1 ? ['1/1'] : []))])),
        watchedTitles: new Set(),
        dislikedTitles: new Set(),
        pick: null,
      });
    }
    this.household = 'family';
  },

  // Syncs Continue watching progress from a real service /api/home payload.
  syncHomeProgress(profileId, homeData) {
    const person = people.get(profileId);
    if (!person || !homeData) return;
    const next = new Map();
    const cont = homeData.rows?.find((r) => r.watching);
    if (cont) {
      for (const t of cont.items) if (t.place) next.set(t.id, t.place);
    }
    if (homeData.titles) {
      for (const [id, t] of homeData.titles) {
        if (t.place && !next.has(id)) next.set(id, t.place);
        if (t.isWatched === true) person.watchedTitles.add(id);
        else if (t.isWatched === false) person.watchedTitles.delete(id);
        if (t.isDisliked === true) person.dislikedTitles.add(id);
        else if (t.isDisliked === false) person.dislikedTitles.delete(id);
      }
    }
    person.progress = next;
  },

  // Syncs Live TV saved and most-watched channels from a real service /api/live payload.
  syncLiveChannels(profileId, liveData) {
    const person = people.get(profileId);
    if (!person || !liveData) return;
    if (Array.isArray(liveData.saved)) person.savedChannels = [...liveData.saved];
    if (Array.isArray(liveData.mostWatched)) {
      const next = new Map();
      const total = liveData.mostWatched.length;
      liveData.mostWatched.forEach((id, i) => next.set(id, total - i));
      person.watchedChannels = next;
    }
  },

  // Syncs a single title's progress/saved/watched flags from /api/title/{id}.
  // isFresh: it was answered just now, not kept from the last time. Then no place means finished or let go elsewhere.
  syncTitleDetail(profileId, detail, { isFresh = false } = {}) {
    const person = people.get(profileId);
    if (!person || !detail?.title) return;
    const { id, title: t, isSaved, isWatched, isDisliked, episodes } = detail;
    if (t.place) person.progress.set(id, t.place);
    else if (isFresh && !isAheadOfService(profileId, id)) person.progress.delete(id);
    const has = person.saved.includes(id);
    if (isSaved && !has) person.saved.unshift(id);
    else if (!isSaved && has) person.saved.splice(person.saved.indexOf(id), 1);
    if (isWatched) person.watchedTitles.add(id);
    else person.watchedTitles.delete(id);
    if (isDisliked === true) person.dislikedTitles.add(id);
    else if (isDisliked === false) person.dislikedTitles.delete(id);
    if (Array.isArray(episodes) && episodes.length) {
      if (!person.watched.has(id)) person.watched.set(id, new Set());
      const set = person.watched.get(id);
      for (const ep of episodes) {
        const key = `${ep.season ?? detail.season}/${ep.n}`;
        if (ep.isWatched) set.add(key);
        else set.delete(key);
      }
    }
  },

  // Who lives here, in their usual order.
  get people() {
    const ids = demoHousehold ? (demoHousehold(this.household)?.people ?? order) : order;
    return ids.map((id) => people.get(id)?.profile).filter(Boolean);
  },
  get me() { return people.get(this.profileId) ?? people.get(order[0]) ?? emptyPerson(); },
  person: (id) => people.get(id),
  isSaved(id) { return this.me.saved.includes(id); },
  toggleSaved(id) {
    const { saved } = this.me;
    const i = saved.indexOf(id);
    if (i < 0) saved.unshift(id); else saved.splice(i, 1);
    return i < 0;
  },
  isChannelSaved(id) { return this.me.savedChannels.includes(id); },
  toggleChannelSaved(id) {
    const { savedChannels } = this.me;
    const i = savedChannels.indexOf(id);
    if (i < 0) savedChannels.unshift(id); else savedChannels.splice(i, 1);
    return i < 0;
  },
  watchChannel(id) {
    const { watchedChannels } = this.me;
    watchedChannels.set(id, (watchedChannels.get(id) ?? 0) + 1);
  },
  progress(id) { return this.me.progress.get(id); },
  // It was not for them, or they are done with it. The title itself stays, as if it was never started.
  removeProgress(id) { this.me.progress.delete(id); },
  // The latest thing watched moves to the front of Continue watching.
  setProgress(id, value) {
    const { progress } = this.me;
    const rest = [...progress].filter(([key]) => key !== id);
    progress.clear();
    progress.set(id, value);
    for (const [key, v] of rest) progress.set(key, v);
  },
  // What each person chose, for keeping (?demo=1). Anything odd in what was kept is skipped.
  get settings() { return Object.fromEntries([...people].map(([id, p]) => [id, p.options])); },
  set settings(kept) {
    for (const [id, p] of people) p.options = readOptions(kept?.[id]);
  },
  // Whether they ever watched another episode of this show, in whatever season.
  hasBegun: ({ id, s, e }) => [...store.me.watched.get(id) ?? []].some((episode) => episode !== `${s}/${e}`),
  addWatched({ id, s, e }) {
    const { watched } = this.me;
    if (!watched.has(id)) watched.set(id, new Set());
    watched.get(id).add(`${s}/${e}`);
  },
  isTitleWatched(id) { return this.me.watchedTitles.has(id); },
  setTitleWatched(id, on) {
    if (on) this.me.watchedTitles.add(id);
    else this.me.watchedTitles.delete(id);
  },
  isTitleDisliked(id) { return this.me.dislikedTitles.has(id); },
  setTitleDisliked(id, on) {
    if (on) this.me.dislikedTitles.add(id);
    else this.me.dislikedTitles.delete(id);
  },
  isEpisodeWatched(id, s, e) {
    return this.me.watchedTitles.has(id) || Boolean(this.me.watched.get(id)?.has(`${s}/${e}`));
  },
  setEpisodeWatched(id, s, e, on) {
    const { watched } = this.me;
    if (!watched.has(id)) watched.set(id, new Set());
    const key = `${s}/${e}`;
    if (on) watched.get(id).add(key);
    else watched.get(id).delete(key);
  },
  watchedEpisodesOf(id) { return new Set(this.me.watched.get(id) ?? []); },
  restoreWatchedEpisodes(id, set) {
    if (set && set.size) this.me.watched.set(id, new Set(set));
    else this.me.watched.delete(id);
  },
};
