// One letter fits nearly everything, so results start at this many.
export const LETTERS_MIN = 2;

// PROVISIONAL. How many titles may be searched at the same time. The real limit is not published.
export const SEARCHES = {
  atStart: 3, // the first Continue watching titles, once a profile is chosen
  otherwise: 1, // a focused card, an open title page, the next episode
};
