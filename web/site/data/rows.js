// MOCKED. The rows of the main page, in order. This is the one place that decides them.
// The builders are in js/demo.js. Nothing here is computed from real viewing.
export const COUNTRY = 'nl'; // named in lang/, as country.nl

// Everyone starts with these four. Continue watching disappears when nothing is in progress.
export const FIRST_ROWS = [
  { type: 'continue' },
  { type: 'movies' },
  { type: 'series' },
  { type: 'greats' },
];

// Then it goes deeper, differently for each person, while scrolling down.
// `genre` names the row. `also` and `people` are blended in without saying so.
export const DEEPER_ROWS = {
  alex: [
    { type: 'because', id: 'orbital-horizon' },
    { type: 'like' },
    { type: 'because', id: 'charge' },
    { type: 'genre', genre: 'Adventure', also: ['Action', 'Documentary'], people: ['Hjalti Hjálmarsson'] },
    { type: 'tonight' },
    { type: 'best' },
    { type: 'trending' },
    { type: 'genre', genre: 'Sci-fi', also: ['Mystery'], people: ['Andy Goralczyk'] },
  ],
  sam: [
    { type: 'because', id: 'cosmos-laundromat' },
    { type: 'like' },
    { type: 'tonight' },
    { type: 'genre', genre: 'Comedy', also: ['Drama'], people: ['Hjalti Hjálmarsson'] },
    { type: 'trending' },
    { type: 'because', id: 'iron-meridian' },
    { type: 'genre', genre: 'Drama', also: ['Mystery', 'History'], people: [] },
    { type: 'best' },
  ],
  robin: [
    { type: 'like' },
    { type: 'trending' },
    { type: 'genre', genre: 'Adventure', also: ['Fantasy'], people: [] },
    { type: 'tonight' },
    { type: 'best' },
    { type: 'because', id: 'spring' },
    { type: 'genre', genre: 'Animation', also: ['Family'], people: [] },
    { type: 'because', id: 'sintel' },
  ],
};
