// Which picture a title gets. Any title can turn up, so every step has a next best one. No DOM in here.
//   titled   a wide picture with the title in it
//   logo     a clean wide picture with the logo laid over it
//   text     the same with the title as text
//   poster   no wide picture at all: the upright poster, as high as the other cards and narrower
import { source } from './source.js';
import { store } from './store.js';

const wayOf = (t) => {
  if (t.card) return 'titled';
  if (t.clean || !t.poster) return t.logo ? 'logo' : 'text';
  return 'poster';
};

// The preview bar (?demo=1) can pretend that pictures are missing, a few of each kind.
const PRETEND = [null, 'logo', null, 'text', null, 'poster'];
const pretend = (t) => {
  if (!store.mixed) return null;
  const idx = source.demo?.mixedIndex(t);
  return idx >= 0 ? PRETEND[idx % PRETEND.length] : null;
};

// { way, card: the picture on a card, large: the one behind the takeover, small: wide without fade, tall, heroTall, preFaded }
export function artOf(t, { view = null, pick = false } = {}) {
  if (!t) return { way: 'text', tall: false, heroTall: false, preFaded: false, card: null, large: null, small: null };
  if (t.fromService) {
    const rawWay = t.artKind || 'text';
    const way = rawWay === 'logo' && !t.logo ? 'text' : rawWay;
    const tall = way === 'poster';
    let large = t.wide;
    let preFaded = false;
    if (pick && view !== 'phone' && t.heroPick) { large = t.heroPick; preFaded = true; }
    else if (view === 'tv' && t.heroTv) { large = t.heroTv; preFaded = true; }
    else if (view === 'desktop' && t.heroDesktop) { large = t.heroDesktop; preFaded = true; }
    else if (view === 'phone' && t.heroPhone) { large = t.heroPhone; preFaded = true; }
    return {
      way,
      tall,
      heroTall: Boolean(t.artTall),
      preFaded,
      card: t.card ?? null,
      large: large ?? t.card ?? null,
      small: t.wide ?? t.card ?? null,
    };
  }
  const way = pretend(t) ?? wayOf(t);
  const tall = way === 'poster';
  return {
    way,
    tall,
    heroTall: tall,
    preFaded: false,
    card: tall ? t.poster : way === 'titled' ? t.card : t.clean,
    large: tall ? t.poster : t.hero ?? t.clean ?? t.card ?? t.poster,
    small: tall ? t.poster : t.clean ?? t.card ?? t.poster,
  };
}
