// MOCKED. Three sample people with invented viewing history.
// `forYou` and `taste` stand in for a recommendation service. Nothing here is computed from real viewing.
// Robin has nothing in progress on purpose, to show the main page starting on the featured set.
export const PROFILES = [
  {
    id: 'alex',
    name: 'Alex',
    avatar: 'assets/avatars/fox.svg',
    animal: 'fox', // the same face on the loading screen, in js/faces.js
    continue: [
      { id: 'orbital-horizon', s: 2, e: 3, at: 0.42 },
      { id: 'charge', at: 0.61 },
      { id: 'fathom-line', s: 3, e: 2, at: 0.15 },
    ],
    saved: ['sintel', 'farther-light', 'tears-of-steel', 'elephants-dream', 'tour-of-the-moon'],
    savedChannels: ['open-field', 'wild-hours'],
    watchedChannels: [['harbour-one', 12], ['open-field', 8], ['civic-news', 5]],
    taste: ['Sci-fi', 'Mystery', 'Action', 'Documentary'],
    forYou: ['singularity', 'tears-of-steel', 'elephants-dream', 'farther-light', 'iron-meridian', 'sintel', 'tour-of-the-moon', 'caldera-and-ice', 'epoque-of-light', 'pollen-and-wing'],
  },
  {
    id: 'sam',
    name: 'Sam',
    avatar: 'assets/avatars/owl.svg',
    animal: 'owl', // the same face on the loading screen, in js/faces.js
    continue: [
      { id: 'iron-meridian', s: 3, e: 1, at: 0.35 },
      { id: 'wing-it', at: 0.22 },
      { id: 'fathom-line', s: 2, e: 2, at: 0.7 },
    ],
    saved: ['epoque-of-light', 'cosmos-laundromat', 'coffee-run', 'sprite-fright'],
    savedChannels: ['matinee'],
    watchedChannels: [['northlight', 9], ['after-dark', 4]],
    taste: ['Comedy', 'Drama', 'Mystery', 'Documentary'],
    forYou: ['cosmos-laundromat', 'sprite-fright', 'epoque-of-light', 'coffee-run', 'big-buck-bunny', 'orbital-horizon', 'glass-half', 'caldera-and-ice', 'farther-light', 'a-trip-to-the-moon'],
  },
  {
    id: 'robin',
    name: 'Robin',
    avatar: 'assets/avatars/cat.svg',
    animal: 'cat', // the same face on the loading screen, in js/faces.js
    continue: [],
    saved: ['spring', 'big-buck-bunny', 'pollen-and-wing'],
    savedChannels: [],
    watchedChannels: [],
    taste: ['Animation', 'Family', 'Fantasy', 'Adventure'],
    forYou: ['spring', 'big-buck-bunny', 'sintel', 'wing-it', 'caminandes', 'pollen-and-wing', 'singularity', 'fathom-line', 'the-daily-dweebs', 'caldera-and-ice', 'iron-meridian', 'hero'],
  },
];
