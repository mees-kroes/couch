// The words that describe a title. The takeover says only what matters at a glance.
// The title page says the rest, in steps from large and bright to small and quiet.
import { el, kindsLine, lengthLine, logo } from './dom.js';
import { duration, placeOf, quietLine } from './library.js';
import { store } from './store.js';

const logoBox = (t, size) => el('div', { class: 'logo-box' }, logo(t, size));
const synopsis = (t) => [el('p', { class: 'synopsis lines-2' }, t.synopsis)];

// The takeover, above the button. Rating, genres, popularity and synopsis help to choose, so a title that was started has none.
export const lead = (t, size) => [
  logoBox(t, size),
  lengthLine(t, { rated: !store.progress(t.id) }),
  kindsLine(t, { keepSpace: true }),
];

export const glance = (t) => (!store.progress(t.id) && t.synopsis ? synopsis(t) : []);

// The title page always has the rating.
export const pageLead = (t, size) => [logoBox(t, size), lengthLine(t, { rated: true })];

// Below the buttons on the title page.
export const details = (t) => [
  ...t.synopsis ? synopsis(t) : [],
  el('p', { class: 'quiet' }, quietLine(t)),
];

export const episodeLead = (t, s, e, size) => [
  logoBox(t, size),
  el('p', { class: 'length' }, [placeOf({ s, e: e.n }), e.runtime && duration(e.runtime)].filter(Boolean).join(' · ')),
];

export const episodeDetails = (e) => [
  el('p', { class: 'episode-name' }, e.name),
  el('p', { class: 'synopsis lines-3' }, e.synopsis),
];
