// A small fake Couch service matching the HTTP API, with invented titles and people.
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';

const LANG_DIR = new URL('../site/lang/', import.meta.url);

export const FAMILY_CODE = 'M4KP7WXR';
export const SOLO_CODE = 'N8TV3QYC';
export const IMAGES_PREFIX = '/img/00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff/';

const EXTRA_NAMES = [
  'Copper Fog', 'Evening Ferry', 'Quiet Orchard', 'Granite Bay',
  'Cedar Ridge', 'Tidewater', 'Stone Valley', 'Silver Loom',
  'Red Beacon', 'Amber Drift', 'Cloud Foundry', 'Pine Crossing',
  'Moss and Iron', 'Dusk Pavilion',
];

const LIVE_COUNTRIES = [
  ['NL', 220],
  ['GB', 60],
  ['BE', 40],
  ['DE', 35],
  ['FR', 25],
];
const LIVE_API_KINDS = ['general', 'sport', 'news', 'movies', 'kids', 'documentary', 'music', 'regional', 'other'];

// Builds 380 invented channels (242 with a live guide, 138 without), including a dead first source and no-logo channels.
function makeLiveChannels() {
  const list = [];
  let guided = 0;
  const nowMs = Date.now();
  const makeGuide = (idx) => {
    const startAt = nowMs - 20 * 60 * 1000;
    const endAt = nowMs + 40 * 60 * 1000;
    const pic = idx % 2 === 1 ? `prog-${idx}.jpg` : null;
    const nextPic = idx === 1 ? 'late-1.jpg' : null;
    return {
      now: { name: `Evening Hour ${idx}`, synopsis: `Live broadcast ${idx}.`, ...(pic ? { picture: pic } : {}), start_at: startAt, end_at: endAt },
      next: { name: `Late Edition ${idx}`, ...(nextPic ? { picture: nextPic } : {}), start_at: endAt, end_at: endAt + 60 * 60 * 1000 },
    };
  };

  // Named test channels first in NL (ChannelNumber order).
  list.push({
    id: 'ch-nl-1',
    name: 'Beacon One',
    country: 'NL',
    kind: 'general',
    logo: 'live-bright.png',
    sources: 2,
    deadSources: new Set(),
    ...makeGuide(1),
  });
  guided += 1;

  list.push({
    id: 'ch-dark-logo',
    name: 'Ink Network',
    country: 'NL',
    kind: 'general',
    logo: 'live-dark.png',
    sources: 1,
    deadSources: new Set(),
    ...makeGuide(2),
  });
  guided += 1;

  list.push({
    id: 'ch-no-logo',
    name: 'Plain Wave',
    country: 'NL',
    kind: 'general',
    logo: null,
    sources: 1,
    deadSources: new Set(),
    now: null,
    next: null,
  });

  list.push({
    id: 'ch-dead-first',
    name: 'Arena Sport 1',
    country: 'NL',
    kind: 'sport',
    logo: 'live-bright.png',
    sources: 2,
    deadSources: new Set([0]), // source 0 never starts / fails; source 1 works
    now: { name: 'Cup Final Live', synopsis: 'Championship match.', picture: 'cup-final.jpg', start_at: nowMs - 15 * 60 * 1000, end_at: nowMs + 45 * 60 * 1000 },
    next: { name: 'Match Review', start_at: nowMs + 45 * 60 * 1000, end_at: nowMs + 105 * 60 * 1000 },
  });
  guided += 1;

  list.push({
    id: 'ch-all-dead',
    name: 'Broken Arena 2',
    country: 'NL',
    kind: 'sport',
    logo: 'live-bright.png',
    sources: 2,
    deadSources: new Set([0, 1]), // every source fails
    now: null,
    next: null,
  });

  list.push({
    id: 'ch-sport-3',
    name: 'Trackside Three',
    country: 'NL',
    kind: 'sport',
    logo: 'live-bright.png',
    sources: 1,
    deadSources: new Set(),
    now: { name: 'Cycling Tour', synopsis: 'Mountain stage.', picture: 'cycling-tour.jpg', start_at: nowMs - 10 * 60 * 1000, end_at: nowMs + 50 * 60 * 1000 },
    next: { name: 'Highlights', start_at: nowMs + 50 * 60 * 1000, end_at: nowMs + 110 * 60 * 1000 },
  });
  guided += 1;

  const nlAlready = list.length;
  let seq = nlAlready + 1;
  for (const [country, target] of LIVE_COUNTRIES) {
    const startCount = country === 'NL' ? nlAlready : 0;
    for (let i = startCount; i < target; i++) {
      const kind = LIVE_API_KINDS[i % LIVE_API_KINDS.length];
      const hasGuide = guided < 242;
      if (hasGuide) guided += 1;
      const g = hasGuide ? makeGuide(seq) : { now: null, next: null };
      list.push({
        id: `ch-${country.toLowerCase()}-${seq}`,
        name: `${country} Channel ${seq}`,
        country,
        kind,
        logo: seq % 11 === 0 ? null : (seq % 7 === 0 ? 'live-dark.png' : 'live-bright.png'),
        sources: seq % 5 === 0 ? 2 : 1,
        deadSources: new Set(),
        ...g,
      });
      seq += 1;
    }
  }
  return list;
}

function makeCatalog() {
  const titles = {
    'movie-2001': {
      kind: 'movie',
      name: 'The Lantern Maker',
      year: '2021',
      last_year: null,
      genres: ['adventure', 'fantasy', 'sci-fi', 'mystery', 'drama'],
      length: [{ key: 'duration', minutes: 142 }],
      rating: 4.3,
      synopsis: 'An apprentice travels along a coastal railway to return a lost brass lantern.',
      synopsis_nl: 'Een leerling reist langs een kustspoorlijn om een verloren lantaarn terug te brengen.',
      trailer: 'AAAAAAAAAAA',
      cast: ['Bram Vermeer', 'Sanne Dijk', 'Koen Brouwer'],
      art: {
        kind: 'titled',
        card: 'lanternCard.jpg',
        logo: { file: 'lanternLogo.png', ratio: 4.2 },
        hero: 'lanternHero.jpg',
        is_tall: false,
      },
    },
    'series-2002': {
      kind: 'series',
      name: 'Harbour of Glass',
      year: '2022',
      last_year: null,
      genres: ['drama', 'crime'],
      length: [{ key: 'duration', minutes: 48 }, { key: 'episodes_left', count: 6 }],
      rating: 4.4,
      synopsis: 'Inspectors in a quiet port untangle a smuggling ring hidden inside a shipyard.',
      synopsis_nl: 'Inspecteurs in een rustige haven ontrafelen een smokkelnetwerk op een scheepswerf.',
      trailer: 'BBBBBBBBBBB',
      cast: ['Lotte Bakker', 'Daan Visser'],
      art: {
        kind: 'logo',
        card: 'harbourCard.jpg',
        logo: { file: 'harbourLogo.png', ratio: 5.1 },
        hero: 'harbourHero.jpg',
        is_tall: false,
      },
      place: { season: 1, episode: 2, episode_name: 'Low Tide', at: 0.35, minutes_left: 31 },
      seasons: [
        { season: 1, episodes: 7, watched: 1 },
        { season: 2, episodes: 5, watched: 0 },
      ],
      episodesBySeason: {
        1: [
          { season: 1, episode: 1, name: 'First Fog', synopsis: 'A freighter arrives without its manifest.', minutes: 46, still: 'harbourS1E1.jpg', is_watched: true, at: 0 },
          { season: 1, episode: 2, name: 'Low Tide', synopsis: 'The dockmaster discovers a sealed crate.', minutes: 48, still: 'harbourS1E2.jpg', is_watched: false, at: 0.35 },
          { season: 1, episode: 3, name: 'Bell Buoy', synopsis: 'An old logbook points north.', minutes: 47, still: null, is_watched: false, at: 0 },
        ],
        2: [
          { season: 2, episode: 1, name: 'Winter Pier', synopsis: 'Ice closes the outer channel.', minutes: 50, still: 'harbourS2E1.jpg', is_watched: false, at: 0 },
          { season: 2, episode: 2, name: 'Dry Dock', synopsis: 'A witness returns from abroad.', minutes: 49, still: 'harbourS2E2.jpg', is_watched: false, at: 0 },
        ],
      },
      similar: ['series-2005', 'series-2006', 'movie-2001', 'movie-2007'],
    },
    'movie-2003': {
      kind: 'movie',
      name: 'Northbound Signal',
      year: '2023',
      last_year: null,
      genres: ['thriller', 'mystery'],
      length: [{ key: 'time_left', minutes: 42 }],
      rating: 4.0,
      synopsis: 'A night dispatcher hears an unexpected broadcast on an abandoned mountain line.',
      synopsis_nl: 'Een nachtwaker hoort een onverwacht signaal op een verlaten berglijn.',
      trailer: null,
      cast: ['Eva Meijer', 'Thijs Kok'],
      art: {
        kind: 'text',
        card: null,
        logo: null,
        hero: 'signalHero.jpg',
        is_tall: false,
      },
      place: { at: 0.62, minutes_left: 42 },
      similar: ['movie-2001', 'movie-2004', 'movie-2008', 'movie-2009'],
    },
    'movie-2004': {
      kind: 'movie',
      name: 'Salt and Cedar',
      year: '2019',
      last_year: null,
      genres: ['western', 'drama'],
      length: [{ key: 'duration', minutes: 108 }],
      rating: null,
      synopsis: 'Two carpenters rebuild an inland bridge before the spring thaw.',
      synopsis_nl: 'Twee timmerlieden herbouwen een brug voor de dooi begint.',
      trailer: null,
      cast: ['Bram Kuiper'],
      art: {
        kind: 'poster',
        card: 'saltPoster.jpg',
        logo: null,
        hero: 'saltPosterHero.jpg',
        is_tall: true,
      },
      similar: ['movie-2001', 'movie-2007', 'movie-2008', 'movie-2010'],
    },
    'series-2005': {
      kind: 'series',
      name: 'Winter Clockwork',
      year: '2020',
      last_year: '2024',
      genres: ['sci-fi', 'mystery'],
      length: [{ key: 'per_episode', minutes: 52 }, { key: 'seasons', count: 3 }],
      rating: 4.5,
      chart: { list: 'netflix', country: 'NL', rank: 4 },
      synopsis: 'Watchmakers map a recurring magnetic storm over an alpine town.',
      synopsis_nl: 'Klokkenmakers brengen een terugkerende magnetische storm in kaart.',
      trailer: 'CCCCCCCCCCC',
      cast: ['Fleur Vos', 'Lars Hendriks'],
      art: {
        kind: 'titled',
        card: 'clockworkCard.jpg',
        logo: { file: 'clockworkLogo.png', ratio: 3.8 },
        hero: 'clockworkHero.jpg',
        is_tall: false,
      },
      seasons: [{ season: 1, episodes: 8, watched: 0 }],
      episodesBySeason: {
        1: [{ season: 1, episode: 1, name: 'Pendulum', synopsis: 'Clocks stop across the valley.', minutes: 52, still: 'clockS1E1.jpg', is_watched: false, at: 0 }],
      },
      similar: ['series-2002', 'movie-2001', 'movie-2008', 'movie-2011'],
    },
    'series-2006': {
      kind: 'series',
      name: 'Paper Bridges',
      year: '2024',
      last_year: null,
      genres: ['drama', 'tv-movie', 'kids'],
      length: [{ key: 'duration', minutes: 41 }, { key: 'last_episode' }],
      rating: 3.9,
      synopsis: 'Neighbors fold maps to find an old canal route through their town.',
      synopsis_nl: 'Buren vouwen kaarten om een oude vaarroute terug te vinden.',
      trailer: null,
      cast: ['Noa Peters'],
      art: {
        kind: 'logo',
        card: 'bridgesCard.jpg',
        logo: { file: 'bridgesLogo.png', ratio: 4.4 },
        hero: 'bridgesHero.jpg',
        is_tall: false,
      },
      seasons: [{ season: 1, episodes: 4, watched: 3 }],
      episodesBySeason: {
        1: [{ season: 1, episode: 4, name: 'Open Lock', synopsis: 'The final gate opens at sunrise.', minutes: 41, still: 'bridgesS1E4.jpg', is_watched: false, at: 0 }],
      },
      similar: ['series-2002', 'movie-2001', 'movie-2009', 'movie-2012'],
    },
  };

  EXTRA_NAMES.forEach((name, i) => {
    const id = `movie-${2007 + i}`;
    const genres = [['action', 'adventure'], ['comedy', 'romance'], ['sci-fi', 'thriller'], ['crime', 'drama'], ['documentary', 'history']][i % 5];
    titles[id] = {
      kind: 'movie',
      name,
      year: String(2015 + (i % 10)),
      last_year: null,
      genres,
      length: [{ key: 'duration', minutes: 95 + i * 4 }],
      rating: Number((3.6 + (i % 5) * 0.2).toFixed(1)),
      ...(i === 0 ? { chart: { list: 'week' } } : {}),
      synopsis: `An invented story about ${name}.`,
      synopsis_nl: `Een verzonnen verhaal over ${name}.`,
      trailer: null,
      cast: ['Joris Smit', 'Tessa Dekker'],
      art: {
        kind: 'titled',
        card: `extraCard${i + 1}.jpg`,
        logo: { file: `extraLogo${i + 1}.png`, ratio: 4.0 },
        hero: `extraHero${i + 1}.jpg`,
        is_tall: false,
      },
      similar: ['movie-2001', 'series-2002', 'movie-2004', 'series-2005'],
    };
  });

  return titles;
}

const cleanCode = (s) => String(s ?? '').replace(/[\s\u2010-\u2015-]/g, '').toUpperCase();

function summaryOf(raw, lang, includePlace, includeChart = true) {
  const out = {
    kind: raw.kind,
    name: raw.name,
    year: raw.year,
    last_year: raw.last_year,
    genres: raw.genres,
    length: raw.length,
    rating: raw.rating,
    synopsis: lang === 'nl' && raw.synopsis_nl ? raw.synopsis_nl : raw.synopsis,
    trailer: raw.trailer,
    art: raw.art,
  };
  if (includePlace && raw.place) out.place = raw.place;
  else out.length = raw.length.map((part) => (part.key === 'time_left' ? { key: 'duration', minutes: 110 } : part)); // like the real one: no place, no time left
  if (includeChart && raw.chart) out.chart = raw.chart;
  return out;
}

export async function startFakeService() {
  const catalog = makeCatalog();
  const allIds = Object.keys(catalog);
  const extraIds = allIds.filter((id) => id.startsWith('movie-20'));

  const profilesByHousehold = {
    maple: [
      {
        id: 'maple-nora',
        name: 'Nora',
        is_locked: false,
        settings: {
          language: 'en',
          trailers: true,
          ask_after: 3,
          audio: ['original'],
          subtitles: ['en', 'nl'],
          subtitles_on: true,
          subtitle_size: 'medium',
          face: { animal: 'fox', colour: 'amber' },
        },
      },
      {
        id: 'maple-milo',
        name: 'Milo',
        is_locked: false,
        settings: {
          language: 'nl',
          trailers: false,
          ask_after: 2,
          audio: ['original'],
          subtitles: ['nl', 'en'],
          subtitles_on: true,
          subtitle_size: 'small',
        },
      },
      {
        id: 'maple-pin',
        name: 'Locked',
        is_locked: true,
        settings: {
          language: 'en',
          trailers: true,
          ask_after: 3,
          audio: ['original'],
          subtitles: ['en'],
          subtitles_on: true,
          subtitle_size: 'medium',
        },
      },
    ],
    solo: [
      {
        id: 'solo-bram',
        name: 'Bram',
        is_locked: false,
        settings: {
          language: 'en',
          trailers: true,
          ask_after: 3,
          audio: ['original'],
          subtitles: ['en'],
          subtitles_on: true,
          subtitle_size: 'medium',
          face: { animal: 'owl', colour: 'navy' },
        },
      },
    ],
  };

  const languages = [
    { code: 'nl', english_name: 'Dutch; Flemish', name: 'Nederlands' },
    { code: 'en', english_name: 'English', name: 'English' },
    { code: 'de', english_name: 'German', name: 'Deutsch' },
    { code: 'fr', english_name: 'French', name: 'Français' },
    { code: 'is', english_name: 'Icelandic', name: '' }, // tests empty `name` fallback to `english_name`
  ];

  const validLangCodes = new Set([
    ...languages.map((l) => l.code),
    'en', 'nl', 'de', 'fr', 'es', 'it', 'pt', 'pl', 'tr', 'sq', 'ro', 'uk', 'ru', 'el', 'sv', 'da', 'nb', 'fi', 'cs', 'hu',
  ]);
  const tokens = new Map(); // token -> householdId
  let tokenCounter = 1;
  let playCounter = 1;

  // Per-profile mutable state for saved, continue watching, choices, and rejected files.
  const savedByProfile = new Map([
    ['maple-nora', ['movie-2001', 'movie-2004']],
    ['maple-milo', []],
    ['solo-bram', []],
  ]);
  const continueByProfile = new Map([
    ['maple-nora', ['series-2002', 'movie-2003', 'movie-2001']],
    ['maple-milo', []],
    ['solo-bram', ['movie-2001']],
  ]);
  const choicesByProfile = new Map(); // `${profileId}:${titleId}` -> { audio?, subtitles_on?, subtitle? }
  const rejectedByProfile = new Map(); // `${profileId}:${titleId}` -> Set<fileId>
  const plays = new Map(); // playId -> play record
  const liveChannels = makeLiveChannels(); // 380 channels, 242 with guide
  // The lines of channels of a service that supports `lists`. `state.livePlan(channel)` changes a card.
  const LINE_KINDS = ['general', 'sport', 'movies', 'kids', 'news', 'documentary', 'music', 'regional', 'other', 'radio', 'events', 'nonstop'];
  const LINE_APART = ['radio', 'events', 'nonstop'];
  async function lineAnswer(res, params, p, savedSet) {
    state.lineAsks.push(Object.fromEntries(params));
    if (state.lineWait) await state.lineWait(Object.fromEntries(params));
    if (state.lineFails) { json(res, 500, { error: 'internal' }); return; }
    const all = (state.lineChannels ?? liveChannels).map((c) => ({ ...c }));
    const byList = new Map();
    for (const c of all) {
      if (!byList.has(c.country)) byList.set(c.country, []);
      const own = byList.get(c.country);
      c.number ??= c.kind === 'events' ? null : own.length + 1;
      own.push(c);
    }
    const mine = [...new Set([...(liveSavedByProfile.get(p.id) ?? []), ...(liveWatchedByProfile.get(p.id) ?? [])])].map((id) => all.find((c) => c.id === id)).filter(Boolean);
    const has = (name) => (name === 'mine' ? mine.length > 0 : byList.has(name));
    const list = has(params.get('list')) ? params.get('list') : 'NL';
    const own = list === 'mine' ? mine : byList.get(list) ?? [];
    const whole = own.filter((c) => list === 'mine' || !LINE_APART.includes(c.kind));
    const number = params.has('number') ? Number(params.get('number')) : null;
    const byNumber = number === null ? null : own.find((c) => c.number === number);
    const kind = number !== null ? (byNumber?.kind === 'radio' ? 'radio' : 'all') : (own.some((c) => c.kind === params.get('kind')) ? params.get('kind') : 'all');
    const line = kind === 'all' ? whole : own.filter((c) => c.kind === kind);
    const index = byNumber ? line.indexOf(byNumber) : params.has('at') ? line.findIndex((c) => c.id === params.get('at')) : -1;
    const count = Number(params.get('count') ?? 60);
    const from = index >= 0 ? Math.max(0, index - Math.floor(count / 2)) : Number(params.get('from') ?? 0);
    const lists = [...(mine.length ? ['mine'] : []), 'NL', ...[...byList.keys()].filter((name) => name !== 'NL')];
    json(res, 200, {
      clock: Date.now() + state.clockAheadMs,
      read_at: Date.now(),
      is_old: state.isOld,
      list,
      kind,
      lists: lists.map((name) => ({ list: name, channels: name === 'mine' ? mine.length : byList.get(name).length })),
      kinds: list === 'mine' ? [] : [{ kind: 'all', channels: whole.length }, ...LINE_KINDS.map((name) => ({ kind: name, channels: own.filter((c) => c.kind === name).length })).filter((k) => k.channels)],
      saved: [...savedSet],
      total: line.length,
      from,
      found: index >= 0 ? { id: line[index].id, index } : null,
      channels: line.slice(from, from + count).map((c) => {
        const shift = state.liveTimeOffsetMs || 0;
        const moved = (x) => (x ? { name: x.name, episode: x.episode ?? null, start_at: x.start_at + shift, end_at: x.end_at + shift } : null);
        const card = {
          id: c.id, number: c.number, name: c.name, country: c.country, kind: c.kind, logo: c.logo, picture: c.picture ?? true, sources: c.sources,
          is_saved: savedSet.has(c.id), now: moved(c.now), next: moved(c.next), starts_at: c.starts_at ?? null, about: c.about ?? null,
        };
        return state.livePlan?.(card) ?? card;
      }),
    });
  }
  const liveSavedByProfile = new Map([
    ['maple-nora', ['ch-nl-1']],
    ['maple-milo', []],
    ['solo-bram', []],
  ]);
  const liveWatchedByProfile = new Map([
    ['maple-nora', ['ch-dead-first']],
    ['maple-milo', []],
    ['solo-bram', []],
  ]);
  const watchedTitlesByProfile = new Map([
    ['maple-nora', new Set(['movie-2004'])],
    ['maple-milo', new Set()],
    ['solo-bram', new Set()],
  ]);
  const dislikedTitlesByProfile = new Map([
    ['maple-nora', new Set()],
    ['maple-milo', new Set()],
    ['solo-bram', new Set()],
  ]);
  const watchedEpisodesByProfile = new Map([
    ['maple-nora', new Map([['series-2002', new Set(['1/1'])]])],
    ['maple-milo', new Map()],
    ['solo-bram', new Map()],
  ]);
  const defaultHistoryItems = () => {
    const dec = Date.UTC(2025, 11, 3, 20, 0, 0);
    const nov = Date.UTC(2025, 10, 18, 21, 0, 0);
    const oct = Date.UTC(2025, 9, 10, 19, 0, 0);
    return [
      { id: 'movie-2004', watched_at: dec, is_watched: true, at: 0, episodes: null, last: null },
      { id: 'movie-2003', watched_at: dec - 86400000, is_watched: false, at: 0.62, episodes: null, last: null },
      { id: 'series-2002', watched_at: nov, is_watched: true, at: 0, episodes: 7, last: { season: 1, episode: 7 } },
      { id: 'movie-2007', watched_at: nov - 86400000, is_watched: true, at: 0, episodes: null, last: null },
      { id: 'movie-2008', watched_at: oct, is_watched: true, at: 0, episodes: null, last: null },
    ];
  };
  const historyByProfile = new Map([
    ['maple-nora', defaultHistoryItems()],
    ['maple-milo', []],
    ['solo-bram', []],
  ]);

  const GOOD_VTT_EN = [
    'WEBVTT',
    '',
    'NOTE a comment that must not appear',
    '',
    '1',
    '00:00:01.000 --> 00:00:10.000 align:middle',
    '<i>First line</i> &amp; <b>bold</b>',
    '<c.yellow>Second line</c><br/>Third line',
    '',
    '00:00:12.000 --> 00:00:20.000',
    '{\\an8}After shift &lt;ok&gt;',
  ].join('\n');

  const GOOD_VTT_NL = [
    'WEBVTT',
    '',
    '00:00:01.000 --> 00:00:15.000',
    '<i>Nederlandse</i> regel één',
    'Regel twee',
  ].join('\n');

  const SUBTITLES_VTT = {
    'sub-wrong-422': { status: 422, body: 'bad subtitle' },
    'sub-en-good': { status: 200, body: GOOD_VTT_EN },
    'sub-nl-matched': { status: 200, body: GOOD_VTT_NL },
    'sub-nl-other': { status: 200, body: 'WEBVTT\n\n00:00:01.000 --> 00:00:20.000\nAndere Nederlandse tekst\n' },
    'sub-de-other': { status: 200, body: 'WEBVTT\n\n00:00:01.000 --> 00:00:20.000\nDeutsche Untertitel\n' },
  };

  const state = {
    away: false,
    awayNetworkDrop: false,
    tooManyDevices: false,
    wrongTries: 0,
    connectDelayMs: 0,
    retryAfterSeconds: 2,
    notReadyProfiles: new Set(),
    isOld: false,
    similarPending: new Map(), // titleId -> remaining pending responses
    homeBuilder: null, // optional customizer (profileId, defaultPayload) => payload
    pickBuilder: null,
    requests: [],
    lastSettingsPut: null,
    refuseSave: false,
    refuseUnwatch: false,
    slowPlayPolls: 0, // number of "searching" polls before "ready"
    forceNotPlayable: false,
    earlyBusy: false,
    activeEarlyPlayId: null,
    playStarts: [], // recorded POST /api/play bodies
    cancelledPlays: [],
    reports: [], // recorded POST /api/play/{id}/report payloads
    reportPlan: null, // optional fn(rec, body, req) => { status, body? } | 'drop' | null
    placeAt: undefined, // optional number or fn(rec) => number | undefined (adds place_at to ready play answers)
    scenes: undefined, // optional fn(rec, fileId) => where the small pictures of that file are
    rejects: [], // recorded POST /api/play/{id}/reject payloads
    chooses: [], // the same for /choose
    nextCalls: [], // recorded POST /api/play/{id}/next payloads
    nextDelayMs: 0, // optional delay on /next
    nextPlan: null, // optional async fn(rec, body) or Array for POST /api/play/{id}/next
    fileMeta: null, // optional fn(fileId, rec) or object for per-file audio/subtitles/bytes/parts
    extraSubtitles: null, // optional map/object of subId -> VTT text
    rejectDelayMs: 0, // how long the answer to a reject takes
    chosenBytes: 0, // size of the chosen file, told only when it is not 0
    lastChoicePut: null,
    firstFileMode: 'ok', // 'ok' | 'never_starts' | 'broken' | 'all_broken'
    versions: null, // [[id, quality, is it ready]]: then refusing and choosing go as at the real service
    pretenders: [], // ids that are called ready and are not
    includeWrongFirstSub: false, // puts a 422 subtitle first in 'en'
    hasLiveTv: false,
    imagesPrefix: IMAGES_PREFIX,
    dropTitles: new Set(), // titles returning 404 unknown_title (stale cache tests)
    refuseLiveSave: false,
    refuseLiveWatched: false,
    livePlays: [], // recorded POST /api/live/{id}/play calls
    lineAsks: [], // the questions of GET /api/live?list=…, in order
    lineWait: null, // (question) => promise: holds an answer up
    lineFails: false,
    lineChannels: null, // other channels than the invented ones
    livePlan: null, // (card) => card
    liveWatched: [], // recorded PUT /api/live/{id}/watched calls
    disconnects: [], // recorded POST /api/disconnect calls
    subtitlePlan: new Map(), // subId -> Array<{ status, retryAfter?, body? }>
    subtitleRequests: [], // recorded GET /api/subtitles/{id}
    subtitlesPerPlay: false, // as the real service: the address of a subtitle is good for one play only
    startAgain() { plays.clear(); }, // what a restart does: every play it had in memory is gone
    liveTimeOffsetMs: 0, // shifts live guide timestamps for clock tests
    clockAheadMs: 0, // how far the device's own clock is behind the one of the service
    failLangs: new Set(), // language codes whose /lang/<code>.json returns 404
    langDelayMs: 0, // optional delay on /lang/<code>.json
    t56HasLang: false, // whether /t56/lang/<code>.json exists (default false like compat build)
    searchGenres: null, // optional custom genre list for GET /api/search
    streamOverride: null, // optional override URL for play stream
    liveStreamOverride: null, // optional override URL (or fn(chId, srcIdx)) for live play stream
    liveWays: new Map(), // channel id -> how many ways each of its sources has; without it: a service that only knows sources
    emptyLines: new Set(), // "channel:source:way" that somebody saw without a picture
    subtitleUrlOverride: null, // optional override URL for first English external subtitle
    titleNotReady: new Map(), // titleId -> { remaining, retryAfter }
    titleError: new Map(), // titleId -> { status, error }
    connectResponse: null, // optional { status, body, headers } override for POST /api/connect
    savedBuilder: null,
    searchBuilder: null,
    historyBuilder: null,
    whyBuilder: null,
    refuseWatched: false,
    unsupportedWatched: false,
    unsupportedHistory: false,
    unsupportedShown: false,
    unsupportedWhy: false,
    watchedPuts: [],
    watchedDelayMs: 0,
    maxConcurrentWatched: new Map(), // `${profileId}:${titleId}` -> max simultaneous PUTs
    shownRequests: [],
    fetchingPlan: null, // optional Array<{ status: 'fetching'|'ready'|'failed', since?, progress?, reason? }>
    checkPlan: null, // optional fn(rec, body) or Array for POST /api/play/{id}/check
    disableCheckEndpoint: false,
    playChecks: [],
    diaryReports: [],
    diaryStatus: 200,
    diaryForgets: false, // the entries arrive, the trouble in them is not written down
    playBusy: 0, // so many calls under /api/play/ are told to wait first
    versionJson: null, // null -> 404, object -> JSON, string -> raw text
    versionRequests: [],
    can: ['watched', 'history', 'shown', 'dislike', 'diary', 'elsewhere', 'find'], // capabilities advertised by GET /api/health
    refuseDislike: false,
    dislikeDelayMs: 0,
    dislikePuts: [],
    homeDelayMs: 0,
    placesRequests: [],
    placesPlan: null,
    keepPlan: null,
    keepNone: false,
    keepRefreshUrl: null,
    keptPlayDelayMs: 0,
    keptPlayPlan: null,
    extraEpisodes: null,
    setDisliked(profileId, titleId, on) {
      let set = dislikedTitlesByProfile.get(profileId);
      if (!set) { set = new Set(); dislikedTitlesByProfile.set(profileId, set); }
      if (on) set.add(titleId);
      else set.delete(titleId);
    },
    isDisliked(profileId, titleId) {
      return Boolean(dislikedTitlesByProfile.get(profileId)?.has(titleId));
    },
    resetMutable() {
      this.owner = null;
      savedByProfile.set('maple-nora', ['movie-2001', 'movie-2004']);
      savedByProfile.set('maple-milo', []);
      savedByProfile.set('solo-bram', []);
      continueByProfile.set('maple-nora', ['series-2002', 'movie-2003', 'movie-2001']);
      continueByProfile.set('maple-milo', []);
      continueByProfile.set('solo-bram', ['movie-2001']);
      liveSavedByProfile.set('maple-nora', ['ch-nl-1']);
      liveSavedByProfile.set('maple-milo', []);
      liveSavedByProfile.set('solo-bram', []);
      liveWatchedByProfile.set('maple-nora', ['ch-dead-first']);
      liveWatchedByProfile.set('maple-milo', []);
      liveWatchedByProfile.set('solo-bram', []);
      watchedTitlesByProfile.set('maple-nora', new Set(['movie-2004']));
      watchedTitlesByProfile.set('maple-milo', new Set());
      watchedTitlesByProfile.set('solo-bram', new Set());
      dislikedTitlesByProfile.set('maple-nora', new Set());
      dislikedTitlesByProfile.set('maple-milo', new Set());
      dislikedTitlesByProfile.set('solo-bram', new Set());
      watchedEpisodesByProfile.set('maple-nora', new Map([['series-2002', new Set(['1/1'])]]));
      watchedEpisodesByProfile.set('maple-milo', new Map());
      watchedEpisodesByProfile.set('solo-bram', new Map());
      historyByProfile.set('maple-nora', defaultHistoryItems());
      historyByProfile.set('maple-milo', []);
      historyByProfile.set('solo-bram', []);
      choicesByProfile.clear();
      rejectedByProfile.clear();
      plays.clear();
      this.subtitlesPerPlay = false;
      this.refuseSave = false;
      this.refuseUnwatch = false;
      this.refuseLiveSave = false;
      this.refuseLiveWatched = false;
      this.slowPlayPolls = 0;
      this.forceNotPlayable = false;
      this.earlyBusy = false;
      this.activeEarlyPlayId = null;
      this.playStarts.length = 0;
      this.cancelledPlays.length = 0;
      this.reports.length = 0;
      this.reportPlan = null;
      this.placeAt = undefined;
      this.rejects.length = 0;
      this.chooses.length = 0;
      this.nextCalls.length = 0;
      this.nextDelayMs = 0;
      this.nextPlan = null;
      this.fileMeta = null;
      this.extraSubtitles = null;
      this.rejectDelayMs = 0;
      this.chosenBytes = 0;
      this.livePlays.length = 0;
      this.lineAsks.length = 0;
      this.lineWait = null;
      this.lineFails = false;
      this.lineChannels = null;
      this.livePlan = null;
      this.liveWatched.length = 0;
      this.disconnects.length = 0;
      this.connectDelayMs = 0;
      this.subtitleRequests.length = 0;
      this.subtitlePlan.clear();
      this.dropTitles.clear();
      this.hasLiveTv = false;
      this.imagesPrefix = IMAGES_PREFIX;
      this.liveTimeOffsetMs = 0;
      this.clockAheadMs = 0;
      this.lastChoicePut = null;
      this.firstFileMode = 'ok';
      this.versions = null;
      this.pretenders = [];
      this.includeWrongFirstSub = false;
      this.failLangs.clear();
      this.langDelayMs = 0;
      this.t56HasLang = false;
      this.searchGenres = null;
      this.streamOverride = null;
      this.liveStreamOverride = null;
      this.liveWays.clear();
      this.emptyLines.clear();
      this.subtitleUrlOverride = null;
      this.titleNotReady.clear();
      this.titleError.clear();
      this.connectResponse = null;
      this.homeBuilder = null;
      this.pickBuilder = null;
      this.savedBuilder = null;
      this.searchBuilder = null;
      this.historyBuilder = null;
      this.whyBuilder = null;
      this.refuseWatched = false;
      this.unsupportedWatched = false;
      this.unsupportedHistory = false;
      this.unsupportedShown = false;
      this.unsupportedWhy = false;
      this.watchedPuts.length = 0;
      this.watchedDelayMs = 0;
      this.maxConcurrentWatched.clear();
      this.shownRequests.length = 0;
      this.fetchingPlan = null;
      this.checkPlan = null;
      this.disableCheckEndpoint = false;
      this.playChecks.length = 0;
      this.diaryReports.length = 0;
      this.diaryStatus = 200;
      this.diaryForgets = false;
      this.playBusy = 0;
      this.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'elsewhere', 'find'];
      this.refuseDislike = false;
      this.dislikeDelayMs = 0;
      this.dislikePuts.length = 0;
      this.homeDelayMs = 0;
      this.versionJson = null;
      this.versionRequests.length = 0;
      this.placesRequests.length = 0;
      this.placesPlan = null;
      this.keepPlan = null;
      this.keepNone = false;
      this.keepRefreshUrl = null;
      this.keptPlayDelayMs = 0;
      this.keptPlayPlan = null;
      this.extraEpisodes = null;
    },
  };

  const json = (res, status, body, headers = {}) => {
    res.writeHead(status, { 'Content-Type': 'application/json', ...headers });
    res.end(JSON.stringify(body));
  };

  const readBody = (req) => new Promise((resolve) => {
    let buf = '';
    req.on('data', (chunk) => { buf += chunk; });
    req.on('end', () => {
      try { resolve(buf ? JSON.parse(buf) : {}); } catch { resolve(null); }
    });
  });

  const activeWatched = new Map();
  const buildTitlesMap = (ids, lang, includePlace = false) => {
    const includeChart = Array.isArray(state.can) && state.can.includes('elsewhere');
    const map = {};
    for (const id of ids) {
      if (catalog[id]) map[id] = summaryOf(catalog[id], lang, includePlace, includeChart);
    }
    return map;
  };

  const defaultHome = (profile) => {
    const lang = profile.settings.language;
    const isFresh = profile.id === 'maple-milo';
    const contIds = continueByProfile.get(profile.id) ?? [];
    const rows = isFresh
      ? [
        { id: 'pop-movies', name: { key: 'popular_movies' }, titles: extraIds.slice(0, 12) },
        { id: 'pop-series', name: { key: 'popular_series' }, titles: ['series-2002', 'series-2005', 'series-2006'] },
        { id: 'greats', name: { key: 'greats' }, titles: ['movie-2001', 'movie-2004', 'series-2005', 'movie-2007'] },
        { id: 'rated-genre', name: { key: 'highly_rated_genre', values: { genre: 'crime' } }, titles: ['series-2002', 'movie-2010', 'movie-2015'] },
      ]
      : [
        ...(contIds.length ? [{ id: 'continue', name: { key: 'continue_watching' }, titles: [...contIds] }] : []),
        { id: 'movies', name: { key: 'movies_for_you' }, titles: ['movie-2001', 'movie-2004', ...extraIds.slice(0, 10)] },
        { id: 'series', name: { key: 'series_for_you' }, titles: ['series-2005', 'series-2006', 'series-2002'] },
        { id: 'greats', name: { key: 'greats_for_you' }, titles: extraIds.slice(2, 14) },
        { id: 'like', name: { key: 'think_you_like' }, titles: ['movie-2004', 'series-2005', ...extraIds.slice(0, 10)] },
        { id: 'because-movie-2001', name: { key: 'because_you_watched', values: { id: 'movie-2001', title: 'The Lantern Maker' } }, titles: extraIds.slice(1, 11) },
        { id: 'genre-sci-fi', name: { key: 'because_you_like_genre', values: { genre: 'sci-fi' } }, titles: ['series-2005', ...extraIds.slice(2, 12)] },
        { id: 'streaming', name: { key: 'streaming_in_country', values: { country: 'NL' } }, titles: extraIds.slice(0, 12) },
        { id: 'best', name: { key: 'best_now' }, titles: extraIds.slice(3, 13) },
        { id: 'tonight', name: { key: 'movie_tonight' }, titles: extraIds.slice(4, 14) },
      ];
    const disliked = dislikedTitlesByProfile.get(profile.id) ?? new Set();
    const keepRows = (list) => list.map((r) => (r.name.key === 'continue_watching' ? r : { ...r, titles: r.titles.filter((id) => !disliked.has(id)) })).filter((r) => r.titles.length > 0);
    const filteredRows = keepRows(rows);
    const featured = ['movie-2001', 'series-2005', 'movie-2004'].filter((id) => !disliked.has(id));
    const ids = [...new Set([...featured, ...filteredRows.flatMap((r) => r.titles)])];
    const titlesMap = buildTitlesMap(ids, lang, !isFresh);
    // Only include `place` for titles still in Continue watching; mark previously watched titles when elsewhere is supported.
    const contSet = new Set(contIds);
    const watchedSet = watchedTitlesByProfile.get(profile.id) ?? new Set();
    const markWatched = Array.isArray(state.can) && state.can.includes('elsewhere');
    for (const [id, entry] of Object.entries(titlesMap)) {
      if (!contSet.has(id)) delete entry.place;
      if (markWatched && watchedSet.has(id)) entry.is_watched = true;
    }
    const payload = {
      profile: profile.id,
      language: lang,
      has_live_tv: Boolean(state.hasLiveTv),
      has_all_rows: true,
      read_at: Date.now(),
      is_old: state.isOld,
      featured,
      rows: filteredRows,
      titles: titlesMap,
    };
    return state.homeBuilder ? state.homeBuilder(profile.id, payload, buildTitlesMap) : payload;
  };

  function makePlayFiles(titleId, season, episode) {
    const key = season ? `${titleId}-s${season}e${episode}` : titleId;
    const mode = state.firstFileMode;
    const streamFor = (id, idx) => {
      if (mode === 'all_broken') return `https://cdn.example/broken/${id}.mkv`;
      if (idx === 0 && mode === 'never_starts') return `https://cdn.example/never-starts/${id}.mkv`;
      if (idx === 0 && mode === 'broken') return `https://cdn.example/broken/${id}.mkv`;
      return `https://cdn.example/ok/${id}.mp4`;
    };
    const mk = (id, idx, extra) => ({
      id,
      is_hdr: false,
      is_instant: true,
      audio: ['en', 'nl'],
      subtitles: ['en', 'nl', 'de'],
      addon: 'HarbourAddon',
      release: 'bluray',
      is_rejected: false,
      _stream: streamFor(id, idx),
      ...extra,
    });
    const fullHd = Array.from({ length: 14 }, (_, i) => mk(`${key}-fhd-${i + 1}`, i + 1, {
      release: i === 0 ? 'dvd' : i === 1 ? 'tv' : i === 2 ? undefined : 'web',
      addon: i === 2 ? 'LanternAddon' : 'HarbourAddon',
      is_instant: i !== 3,
      _stream: mode === 'all_broken' ? `https://cdn.example/broken/${key}-fhd-${i + 1}.mkv`
        : (mode === 'never_starts' && i < 2 ? `https://cdn.example/never-starts/${key}-fhd-${i + 1}.mkv` : `https://cdn.example/ok/${key}-fhd-${i + 1}.mp4`),
    }));
    if (state.versions) {
      return ['4k', 'full_hd', 'hd', 'sd'].map((quality) => ({
        quality,
        files: state.versions.filter(([, q]) => q === quality).map(([id, , ready]) => mk(id, 1, { is_instant: ready })),
      })).filter((g) => g.files.length);
    }
    const groups = [
      {
        quality: '4k',
        files: [
          mk(`${key}-4k-1`, 0, { is_hdr: true, release: 'bluray' }),
          mk(`${key}-4k-2`, 1, { is_hdr: true, release: 'apple_tv' }),
        ],
      },
      { quality: 'full_hd', files: fullHd },
      { quality: 'hd', files: [(() => { const f = mk(`${key}-hd-1`, 2, { release: 'tv' }); delete f.subtitles; return f; })()] },
    ];
    return groups;
  }

  // What comes after a no, or for who asks for one by hand. Without one that is ready there is only a download left, and
  // one of the refused ones that somebody may still take by hand.
  function versionsAnswer(rec, letGo = null) {
    const refused = rejectedByProfile.get(`${rec.profileId}:${rec.titleId}`) ?? new Set();
    const all = rec.groups.flatMap((g) => g.files);
    const isOut = (f) => refused.has(f.id) || rec.leftOut?.has(f.id);
    const isThere = (f) => f.is_instant && !state.pretenders.includes(f.id);
    const pick = all.find((f) => f.id === rec.chosenId) ?? all.find((f) => isThere(f) && !isOut(f)) ?? all.find((f) => !isThere(f) && !isOut(f));
    if (pick && isThere(pick)) {
      rec.status = 'ready';
      rec.chosenId = pick.id;
      return buildPlayPayload(rec);
    }
    rec.status = 'fetching';
    const ready = all.filter(isThere);
    const instead = (ready.find((f) => f.id !== letGo) ?? ready[0])?.id;
    return { status: 'fetching', id: rec.playId, since: Date.now(), progress: null, ...(instead && { instead }) };
  }

  function buildPlayPayload(rec) {
    const rejSet = rejectedByProfile.get(`${rec.profileId}:${rec.titleId}`) ?? new Set();
    const groups = rec.groups.map((g) => ({
      quality: g.quality,
      files: g.files.map(({ _stream, ...f }) => ({ ...f, is_rejected: rejSet.has(f.id) })),
    }));
    const flat = rec.groups.flatMap((g) => g.files);
    const isLeftOut = (f) => rejSet.has(f.id) || rec.leftOut?.has(f.id);
    const chosenObj = flat.find((f) => f.id === rec.chosenId) ?? flat.find((f) => !isLeftOut(f)) ?? null;
    rec.chosenId = chosenObj?.id ?? null;

    const enTracks = state.subtitleUrlOverride
      ? [
        { id: 'sub-evil', origin: 'matched', url: state.subtitleUrlOverride, is_forced: false, is_sdh: false, is_synced: true },
        { id: 'sub-en-good', origin: 'other', url: '/api/subtitles/sub-en-good', is_forced: false, is_sdh: false, is_synced: false },
      ]
      : state.includeWrongFirstSub
        ? [
          { id: 'sub-wrong-422', origin: 'matched', url: '/api/subtitles/sub-wrong-422', is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-en-good', origin: 'other', url: '/api/subtitles/sub-en-good', is_forced: false, is_sdh: false, is_synced: false },
        ]
        : [
          { id: 'sub-en-emb', origin: 'embedded', index: 3, track: 0, is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-en-good', origin: 'matched', url: '/api/subtitles/sub-en-good', is_forced: false, is_sdh: false, is_synced: true },
        ];

    const ofThisPlay = (languages) => (!state.subtitlesPerPlay ? languages : languages.map((entry) => ({
      ...entry,
      tracks: entry.tracks.map((t) => (t.url ? { ...t, id: `${t.id}--${rec.playId}`, url: `${t.url}--${rec.playId}` } : t)),
    })));
    const rawPlaceAt = typeof state.placeAt === 'function' ? state.placeAt(rec) : state.placeAt;
    const meta = chosenObj && state.fileMeta
      ? (typeof state.fileMeta === 'function' ? state.fileMeta(chosenObj.id, rec) : state.fileMeta[chosenObj.id]) ?? null
      : null;
    const defaultSubs = ofThisPlay([
      { language: 'en', tracks: enTracks },
      {
        language: 'nl',
        tracks: [
          { id: 'sub-nl-emb', origin: 'embedded', index: 4, track: state.includeWrongFirstSub ? 0 : 1, is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-nl-matched', origin: 'matched', url: '/api/subtitles/sub-nl-matched', is_forced: false, is_sdh: false, is_synced: true },
          { id: 'sub-nl-other', origin: 'other', url: '/api/subtitles/sub-nl-other', is_forced: false, is_sdh: false, is_synced: false },
        ],
      },
      {
        language: 'de',
        tracks: [
          { id: 'sub-de-other', origin: 'other', url: '/api/subtitles/sub-de-other', is_forced: false, is_sdh: false, is_synced: false },
        ],
      },
    ]);
    const bytes = meta?.chosen_bytes !== undefined
      ? meta.chosen_bytes
      : (chosenObj ? (state.chosenBytes || (rec.keep ? 1_400_000_000 : 0)) : 0);
    const keepStream = rec.keep && rec.keepFile && chosenObj
      ? (typeof state.keepRefreshUrl === 'function'
        ? state.keepRefreshUrl(chosenObj.id, rec)
        : (state.keepRefreshUrl ?? `https://cdn.example/refreshed/${chosenObj.id}.mp4`))
      : null;
    return {
      status: 'ready',
      id: rec.playId,
      title: rec.titleId,
      season: rec.season,
      episode: rec.episode,
      watched_before: rec.titleId === 'series-2002',
      expected_ms: rec.titleId === 'movie-2003' ? 110 * 60000 : null,
      ...(rawPlaceAt !== undefined ? { place_at: rawPlaceAt } : {}),
      ...(state.scenes ? { scenes: state.scenes(rec, chosenObj?.id ?? null) } : {}),
      parts: meta?.parts ?? (rec.season ? [
        { kind: 'recap', start_ms: 0, end_ms: 15000 },
        { kind: 'intro', start_ms: 20000, end_ms: 80000 },
        { kind: 'ads', start_ms: 120000, end_ms: 150000 },
        { kind: 'credits', start_ms: 2400000, end_ms: 2580000 },
        { kind: 'preview', start_ms: 2580000, end_ms: 2700000 },
      ] : []),
      chosen: chosenObj?.id ?? null,
      ...(chosenObj && bytes && { chosen_bytes: bytes }),
      stream: keepStream ?? (state.streamOverride !== null ? state.streamOverride : (chosenObj?._stream ?? null)),
      audio: meta?.audio ?? [
        { index: 1, track: 0, language: 'en', is_default: true, channels: 6 },
        { index: 2, track: 1, language: 'nl', is_default: false, channels: 2 },
      ],
      default_audio: meta?.default_audio ?? 1,
      subtitles: meta?.subtitles ? ofThisPlay(meta.subtitles) : defaultSubs,
      ...(meta?.hidden_inside && { hidden_inside: meta.hidden_inside }),
      default_subtitle: meta?.default_subtitle ?? enTracks[0].id,
      groups,
    };
  }

  const server = createServer(async (req, res) => {
    const parsed = new URL(req.url, 'http://127.0.0.1');
    const path = parsed.pathname;

    // Self-update version.json (tracked separately so it never pollutes API request assertions).
    if (req.method === 'GET' && path === '/version.json') {
      state.versionRequests.push({ path, search: parsed.search, at: Date.now() });
      if (state.awayNetworkDrop) { req.socket.destroy(); return; }
      if (state.versionJson === null) {
        res.writeHead(404);
        res.end();
        return;
      }
      if (typeof state.versionJson === 'string') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(state.versionJson);
        return;
      }
      json(res, 200, state.versionJson);
      return;
    }

    // Diary intake (tracked separately so background flushes do not affect API count assertions).
    if (req.method === 'POST' && path === '/api/diary') {
      if (state.awayNetworkDrop) { req.socket.destroy(); return; }
      const body = await readBody(req);
      if (state.away || state.diaryStatus >= 500) {
        json(res, state.diaryStatus >= 500 ? state.diaryStatus : 500, { error: 'internal' });
        return;
      }
      if (state.diaryStatus !== 200) {
        json(res, state.diaryStatus, { error: 'unavailable' });
        return;
      }
      state.diaryReports.push({ auth: req.headers.authorization ?? null, body, at: Date.now() });
      json(res, 200, { ok: true, trouble: body?.trouble && !state.diaryForgets ? `T-${state.diaryReports.length}` : null });
      return;
    }

    state.requests.push({ method: req.method, path, query: Object.fromEntries(parsed.searchParams), auth: req.headers.authorization ?? null });

    if (state.awayNetworkDrop) {
      req.socket.destroy();
      return;
    }
    if (state.away) {
      json(res, 500, { error: 'internal' });
      return;
    }

    // Static language JSON files served beside index.html (no auth required).
    if (req.method === 'GET' && /^\/(?:t56\/)?lang\/([a-z]{2,3}(?:-[A-Za-z0-9]+)*)\.json$/.test(path)) {
      const [, code] = path.match(/^\/(?:t56\/)?lang\/([a-z]{2,3}(?:-[A-Za-z0-9]+)*)\.json$/);
      if (state.langDelayMs > 0) await new Promise((r) => setTimeout(r, state.langDelayMs));
      if (path.startsWith('/t56/') && !state.t56HasLang) {
        res.writeHead(404);
        res.end();
        return;
      }
      if (state.failLangs.has(code)) {
        res.writeHead(404);
        res.end();
        return;
      }
      try {
        const body = readFileSync(new URL(`${code}.json`, LANG_DIR), 'utf8');
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(body);
      } catch {
        res.writeHead(404);
        res.end();
      }
      return;
    }

    if (req.method === 'POST' && path === '/api/connect') {
      const body = await readBody(req);
      if (state.connectDelayMs > 0) await new Promise((r) => setTimeout(r, state.connectDelayMs));
      if (state.connectResponse) {
        const cr = state.connectResponse;
        if (typeof cr.rawBody === 'string') {
          res.writeHead(cr.status, cr.headers ?? { 'Content-Type': 'text/plain' });
          res.end(cr.rawBody);
        } else {
          json(res, cr.status, cr.body ?? {}, cr.headers ?? {});
        }
        return;
      }
      if (!body || typeof body.code !== 'string') { json(res, 400, { error: 'bad_request' }); return; }
      if (state.tooManyDevices) { json(res, 409, { error: 'too_many_devices' }); return; }
      const code = cleanCode(body.code);
      if (code === FAMILY_CODE || code === SOLO_CODE) {
        state.wrongTries = 0;
        const household = code === FAMILY_CODE ? 'maple' : 'solo';
        const token = String(tokenCounter++).padStart(64, 'a');
        tokens.set(token, household);
        json(res, 200, { token, household, images: IMAGES_PREFIX });
        return;
      }
      state.wrongTries += 1;
      if (state.wrongTries >= 5) {
        const wait = state.retryAfterSeconds;
        json(res, 429, { error: 'too_many_requests' }, { 'Retry-After': String(wait) });
        return;
      }
      json(res, 403, { error: 'wrong_code' });
      return;
    }

    // All other /api/* endpoints require Authorization: Bearer <token>
    const auth = req.headers.authorization || '';
    const token = auth.startsWith('Bearer ') ? auth.slice(7) : null;
    const household = token ? tokens.get(token) : null;
    if (!household) {
      json(res, 401, { error: 'unknown_device' });
      return;
    }

    const profiles = profilesByHousehold[household];
    const findProfile = () => {
      const pid = parsed.searchParams.get('profile');
      const p = profiles.find((x) => x.id === pid);
      if (!p) { json(res, 404, { error: 'unknown_profile' }); return null; }
      if (p.is_locked) { json(res, 403, { error: 'locked_profile' }); return null; }
      return p;
    };

    if (req.method === 'POST' && path === '/api/disconnect') {
      tokens.delete(token);
      state.disconnects.push({ token, household });
      json(res, 200, { ok: true });
      return;
    }

    if (req.method === 'GET' && path === '/api/profiles') {
      // The account of the household itself comes first in the list when `state.owner` says so.
      const owner = state.owner ? [{ ...profiles[0], id: household, name: 'The house itself', ...state.owner }] : [];
      json(res, 200, { household, images: state.imagesPrefix, has_live_tv: Boolean(state.hasLiveTv), profiles: [...owner, ...profiles] });
      return;
    }

    if (req.method === 'GET' && path === '/api/languages') {
      json(res, 200, languages);
      return;
    }

    if (req.method === 'GET' && path === '/api/home') {
      const p = findProfile();
      if (!p) return;
      if (state.homeDelayMs > 0) await new Promise((r) => setTimeout(r, state.homeDelayMs));
      if (state.notReadyProfiles.has(p.id)) {
        json(res, 503, { error: 'not_ready' });
        return;
      }
      // A title the service no longer knows is not in its rows either.
      const home = defaultHome(p);
      json(res, 200, { ...home, rows: home.rows.map((row) => (row.titles ? { ...row, titles: row.titles.filter((id) => !state.dropTitles.has(id)) } : row)) });
      return;
    }

    if (req.method === 'GET' && path.startsWith('/api/title/')) {
      const p = findProfile();
      if (!p) return;
      const id = decodeURIComponent(path.slice('/api/title/'.length));
      const nr = state.titleNotReady.get(id);
      if (nr && nr.remaining > 0) {
        nr.remaining -= 1;
        const headers = nr.retryAfter != null ? { 'Retry-After': String(nr.retryAfter) } : {};
        json(res, 503, { error: 'not_ready' }, headers);
        return;
      }
      const err = state.titleError.get(id);
      if (err) {
        json(res, err.status, { error: err.error });
        return;
      }
      const raw = state.dropTitles.has(id) ? null : catalog[id];
      if (!raw) { json(res, 404, { error: 'unknown_title' }); return; }
      const lang = p.settings.language;
      const reqSeason = Number(parsed.searchParams.get('season')) || raw.place?.season || raw.seasons?.[0]?.season || null;
      const baseEpisodes = raw.episodesBySeason?.[reqSeason] ?? [];
      const extraEps = state.extraEpisodes?.[id]?.[reqSeason] ?? [];
      const episodes = extraEps.length ? [...baseEpisodes, ...extraEps] : baseEpisodes;
      const pending = state.similarPending.get(id) ?? 0;
      const similarReady = pending <= 0;
      if (pending > 0) state.similarPending.set(id, pending - 1);
      const similar = similarReady ? (raw.similar ?? ['movie-2001', 'movie-2004']) : [];
      const savedList = savedByProfile.get(p.id) ?? [];
      const contList = continueByProfile.get(p.id) ?? [];
      const watchedSet = watchedTitlesByProfile.get(p.id) ?? new Set();
      const dislikedSet = dislikedTitlesByProfile.get(p.id) ?? new Set();
      const epSet = watchedEpisodesByProfile.get(p.id)?.get(id) ?? null;
      const resolvedEpisodes = episodes.map((ep) => ({
        ...ep,
        is_watched: watchedSet.has(id) || (epSet ? epSet.has(`${ep.season}/${ep.episode}`) : Boolean(ep.is_watched)),
      }));
      const summary = summaryOf(raw, lang, contList.includes(id), Array.isArray(state.can) && state.can.includes('elsewhere'));
      const cleanSimilar = similar.filter((sid) => !dislikedSet.has(sid));
      json(res, 200, {
        id,
        title: summary,
        cast: raw.cast ?? [],
        is_saved: savedList.includes(id),
        is_watched: watchedSet.has(id),
        is_disliked: dislikedSet.has(id),
        play: raw.kind === 'series'
          ? { season: summary.place?.season ?? 1, episode: summary.place?.episode ?? 1, at: summary.place?.at ?? 0 }
          : { at: summary.place?.at ?? 0 },
        seasons: raw.seasons ?? [],
        episodes: resolvedEpisodes,
        is_similar_ready: similarReady,
        similar: cleanSimilar,
        titles: buildTitlesMap(cleanSimilar, lang, false),
      });
      return;
    }

    if (req.method === 'GET' && path.startsWith('/api/next/')) {
      const p = findProfile();
      if (!p) return;
      const id = decodeURIComponent(path.slice('/api/next/'.length));
      const raw = catalog[id];
      if (!raw) { json(res, 404, { error: 'unknown_title' }); return; }
      const s = Number(parsed.searchParams.get('season')) || 1;
      const e = Number(parsed.searchParams.get('episode')) || 1;
      const allEps = Object.values(raw.episodesBySeason ?? {}).flat();
      const idx = allEps.findIndex((ep) => ep.season === s && ep.episode === e);
      const next = idx >= 0 && allEps[idx + 1] ? allEps[idx + 1] : null;
      json(res, 200, {
        next,
        countdown_seconds: 10,
        ask_after: p.settings.ask_after,
      });
      return;
    }

    if (path.startsWith('/api/choice/')) {
      const p = findProfile();
      if (!p) return;
      const id = decodeURIComponent(path.slice('/api/choice/'.length));
      const key = `${p.id}:${id}`;
      if (req.method === 'GET') {
        json(res, 200, choicesByProfile.get(key) ?? {});
        return;
      }
      if (req.method === 'PUT') {
        const body = await readBody(req);
        if (!body || typeof body !== 'object') { json(res, 400, { error: 'bad_request' }); return; }
        state.lastChoicePut = { profile: p.id, id, body };
        choicesByProfile.set(key, body);
        json(res, 200, body);
        return;
      }
    }

    if ((req.method === 'PUT' || req.method === 'DELETE') && path.startsWith('/api/saved/')) {
      const p = findProfile();
      if (!p) return;
      if (state.refuseSave) { json(res, 500, { error: 'internal' }); return; }
      const id = decodeURIComponent(path.slice('/api/saved/'.length));
      if (!catalog[id]) { json(res, 404, { error: 'unknown_title' }); return; }
      const list = savedByProfile.get(p.id) ?? [];
      if (req.method === 'PUT') {
        if (!list.includes(id)) list.unshift(id);
        savedByProfile.set(p.id, list);
        json(res, 200, { id, is_saved: true });
      } else {
        savedByProfile.set(p.id, list.filter((x) => x !== id));
        json(res, 200, { id, is_saved: false });
      }
      return;
    }

    if (req.method === 'DELETE' && path.startsWith('/api/continue/')) {
      const p = findProfile();
      if (!p) return;
      if (state.refuseUnwatch) { json(res, 500, { error: 'internal' }); return; }
      const id = decodeURIComponent(path.slice('/api/continue/'.length));
      const list = continueByProfile.get(p.id) ?? [];
      continueByProfile.set(p.id, list.filter((x) => x !== id));
      json(res, 200, { id, removed: true });
      return;
    }

    if (req.method === 'PUT' && path.startsWith('/api/watched/')) {
      const p = findProfile();
      if (!p) return;
      if (state.unsupportedWatched) { json(res, 404, { error: 'unknown_call' }); return; }
      const id = decodeURIComponent(path.slice('/api/watched/'.length));
      if (!catalog[id]) { json(res, 404, { error: 'unknown_title' }); return; }
      const body = await readBody(req);
      if (!body || typeof body !== 'object') { json(res, 400, { error: 'bad_request' }); return; }
      if ('elsewhere' in body && (!Array.isArray(state.can) || !state.can.includes('elsewhere'))) {
        json(res, 400, { error: 'bad_request' });
        return;
      }
      const wKey = `${p.id}:${id}`;
      const curActive = (activeWatched.get(wKey) ?? 0) + 1;
      activeWatched.set(wKey, curActive);
      state.maxConcurrentWatched.set(wKey, Math.max(state.maxConcurrentWatched.get(wKey) ?? 0, curActive));
      try {
        if (state.watchedDelayMs > 0) await new Promise((r) => setTimeout(r, state.watchedDelayMs));
        if (state.refuseWatched) { json(res, 500, { error: 'internal' }); return; }
        state.watchedPuts.push({ profile: p.id, id, body });
      } finally {
        const left = (activeWatched.get(wKey) ?? 1) - 1;
        if (left > 0) activeWatched.set(wKey, left);
        else activeWatched.delete(wKey);
      }
      const titleSet = watchedTitlesByProfile.get(p.id) ?? new Set();
      watchedTitlesByProfile.set(p.id, titleSet);
      const epMap = watchedEpisodesByProfile.get(p.id) ?? new Map();
      watchedEpisodesByProfile.set(p.id, epMap);
      const epSet = epMap.get(id) ?? new Set();
      epMap.set(id, epSet);
      const raw = catalog[id];

      let before;
      if (body.up_to && typeof body.up_to === 'object') {
        const hadEps = [...epSet];
        before = { watched: false, restore_episodes: hadEps };
        const maxS = Number(body.up_to.season) || 1;
        const maxE = Number(body.up_to.episode) || 1;
        for (const [sKey, eps] of Object.entries(raw.episodesBySeason ?? {})) {
          const sn = Number(sKey);
          for (const ep of eps) {
            if (sn < maxS || (sn === maxS && ep.episode <= maxE)) epSet.add(`${sn}/${ep.episode}`);
          }
        }
      } else if (body.season != null && body.episode != null) {
        const key = `${body.season}/${body.episode}`;
        const prevEp = titleSet.has(id) || epSet.has(key);
        before = { watched: prevEp, season: body.season, episode: body.episode };
        if (body.watched) epSet.add(key);
        else { titleSet.delete(id); epSet.delete(key); }
      } else {
        const prev = titleSet.has(id);
        before = { watched: prev };
        if (body.watched) {
          titleSet.add(id);
          continueByProfile.set(p.id, (continueByProfile.get(p.id) ?? []).filter((x) => x !== id));
        } else {
          titleSet.delete(id);
          if (Array.isArray(body.restore_episodes)) {
            epSet.clear();
            for (const k of body.restore_episodes) epSet.add(k);
          } else {
            epSet.clear();
          }
          continueByProfile.set(p.id, (continueByProfile.get(p.id) ?? []).filter((x) => x !== id));
          const hist = historyByProfile.get(p.id) ?? [];
          historyByProfile.set(p.id, hist.filter((x) => x.id !== id));
        }
      }
      json(res, 200, { id, before });
      return;
    }

    if (req.method === 'PUT' && path.startsWith('/api/dislike/')) {
      const p = findProfile();
      if (!p) return;
      if (!Array.isArray(state.can) || !state.can.includes('dislike')) { json(res, 404, { error: 'unknown_call' }); return; }
      if (state.dislikeDelayMs > 0) await new Promise((r) => setTimeout(r, state.dislikeDelayMs));
      if (state.refuseDislike) { json(res, 500, { error: 'internal' }); return; }
      const id = decodeURIComponent(path.slice('/api/dislike/'.length));
      if (!catalog[id]) { json(res, 404, { error: 'unknown_title' }); return; }
      const body = await readBody(req);
      if (!body || typeof body !== 'object' || typeof body.on !== 'boolean') { json(res, 400, { error: 'bad_request' }); return; }
      state.dislikePuts.push({ profile: p.id, id, on: body.on });
      let set = dislikedTitlesByProfile.get(p.id);
      if (!set) { set = new Set(); dislikedTitlesByProfile.set(p.id, set); }
      if (body.on) {
        set.add(id);
        const hist = historyByProfile.get(p.id) ?? [];
        if (!hist.some((x) => x.id === id)) {
          hist.unshift({ id, watched_at: Date.now(), is_watched: false, is_disliked: true, at: 0, episodes: null, last: null });
          historyByProfile.set(p.id, hist);
        } else {
          for (const x of hist) if (x.id === id) x.is_disliked = true;
        }
      } else {
        set.delete(id);
        const hist = historyByProfile.get(p.id) ?? [];
        historyByProfile.set(p.id, hist.filter((x) => !(x.id === id && !x.is_watched && !x.at)));
        for (const x of historyByProfile.get(p.id) ?? []) if (x.id === id) x.is_disliked = false;
      }
      json(res, 200, { id, is_disliked: body.on });
      return;
    }

    if (req.method === 'GET' && path === '/api/history') {
      const p = findProfile();
      if (!p) return;
      if (state.unsupportedHistory) { json(res, 404, { error: 'unknown_call' }); return; }
      const lang = p.settings.language;
      const from = parsed.searchParams.get('from');
      if (state.historyBuilder) {
        json(res, 200, state.historyBuilder(p.id, from, buildTitlesMap));
        return;
      }
      const dislikedSet = dislikedTitlesByProfile.get(p.id) ?? new Set();
      const all = (historyByProfile.get(p.id) ?? []).map((x) => ({ ...x, is_disliked: Boolean(x.is_disliked || dislikedSet.has(x.id)) }));
      const offset = from ? Math.max(0, Number(from) || 0) : 0;
      const pageSize = 3;
      const slice = all.slice(offset, offset + pageSize);
      const next = offset + pageSize < all.length ? String(offset + pageSize) : null;
      const ids = slice.map((x) => x.id);
      json(res, 200, { items: slice, next, titles: buildTitlesMap(ids, lang, false) });
      return;
    }

    if (req.method === 'POST' && path === '/api/shown') {
      const p = findProfile();
      if (!p) return;
      if (state.unsupportedShown) { json(res, 404, { error: 'unknown_call' }); return; }
      const body = await readBody(req);
      state.shownRequests.push({ profile: p.id, body });
      json(res, 200, { ok: true });
      return;
    }

    if (req.method === 'GET' && path === '/api/why') {
      const p = findProfile();
      if (!p) return;
      if (state.unsupportedWhy) { json(res, 404, { error: 'unknown_call' }); return; }
      const lang = p.settings.language;
      if (state.whyBuilder) {
        json(res, 200, state.whyBuilder(p.id, buildTitlesMap));
        return;
      }
      const payload = {
        profile: p.id,
        counts: [{ id: 'movie-2004', weight: 1.0, kind: 'watched' }, { id: 'series-2002', weight: 0.85, kind: 'watched' }],
        not_counted: [{ id: 'movie-2003', reason: 'halfway_only' }],
        rows: [
          {
            id: 'for_you',
            name: { key: 'for_you' },
            titles: [
              { id: 'movie-2001', score: 0.94, parts: { genre: 0.6, rating: 0.34 }, seeds: ['movie-2004'] },
              { id: 'series-2005', score: 0.88, parts: { genre: 0.5, rating: 0.38 }, seeds: ['series-2002'] },
            ],
            left_out: [{ id: 'movie-2009', reason: 'already_seen_recently' }],
          },
        ],
        titles: buildTitlesMap(['movie-2001', 'movie-2003', 'movie-2004', 'series-2002', 'series-2005', 'movie-2009'], lang, false),
      };
      json(res, 200, payload);
      return;
    }

    if (req.method === 'GET' && path.startsWith('/api/subtitles/')) {
      const [subId, ofPlay] = decodeURIComponent(path.slice('/api/subtitles/'.length)).split('--');
      if (ofPlay && !plays.has(ofPlay)) { json(res, 404, { error: 'unknown_play' }); return; }
      state.subtitleRequests.push({ id: subId, at: Date.now() });
      const planned = state.subtitlePlan.get(subId);
      if (planned && planned.length) {
        const step = planned.shift();
        if (step.status === 200) {
          if (step.afterMs) await new Promise((r) => setTimeout(r, step.afterMs));
          res.writeHead(200, { 'Content-Type': 'text/vtt; charset=utf-8', ...(step.timing && { 'X-Couch-Timing': step.timing }) });
          res.end(step.body ?? SUBTITLES_VTT[subId]?.body ?? GOOD_VTT_EN);
          return;
        }
        const headers = { 'Content-Type': 'application/json' };
        if (step.retryAfter != null) headers['Retry-After'] = String(step.retryAfter);
        res.writeHead(step.status, headers);
        res.end(JSON.stringify({ error: step.status === 429 ? 'too_many_requests' : step.status === 503 ? 'not_ready' : 'wrong_subtitle' }));
        return;
      }
      const extraBody = state.extraSubtitles instanceof Map
        ? state.extraSubtitles.get(subId)
        : state.extraSubtitles?.[subId];
      const entry = extraBody != null ? { status: 200, body: extraBody } : SUBTITLES_VTT[subId];
      if (!entry) { json(res, 404, { error: 'unknown_call' }); return; }
      if (entry.status !== 200) {
        res.writeHead(entry.status, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: 'wrong_subtitle' }));
        return;
      }
      const timing = state.subtitleTiming?.[subId]; // 'right' or 'unchecked'; a service of before says nothing
      res.writeHead(200, { 'Content-Type': 'text/vtt; charset=utf-8', ...(timing && { 'X-Couch-Timing': timing }) });
      res.end(entry.body);
      return;
    }

    // Live TV endpoints
    if (req.method === 'GET' && path === '/api/live') {
      const p = findProfile();
      if (!p) return;
      const filterCountry = parsed.searchParams.get('country')?.toUpperCase() || null;
      const filterKind = parsed.searchParams.get('kind')?.toLowerCase() || null;
      const filterQ = parsed.searchParams.get('q')?.trim().toLowerCase() || null;
      const savedSet = new Set(liveSavedByProfile.get(p.id) ?? []);
      const shift = state.liveTimeOffsetMs || 0;
      if (parsed.searchParams.has('list') && state.can?.includes('lists')) {
        await lineAnswer(res, parsed.searchParams, p, savedSet);
        return;
      }
      const serialize = (c) => ({
        id: c.id,
        name: c.name,
        country: c.country,
        kind: c.kind,
        logo: c.logo,
        sources: c.sources,
        is_saved: savedSet.has(c.id),
        ...(c.now ? { now: { ...c.now, start_at: c.now.start_at + shift, end_at: c.now.end_at + shift } } : {}),
        ...(c.next ? { next: { ...c.next, start_at: c.next.start_at + shift, end_at: c.next.end_at + shift } } : {}),
      });
      let filtered = liveChannels;
      if (filterCountry) filtered = filtered.filter((c) => c.country === filterCountry);
      if (filterKind) filtered = filtered.filter((c) => c.kind === filterKind);
      if (filterQ) {
        filtered = filtered.filter((c) => c.name.toLowerCase().includes(filterQ)
          || (c.now?.name?.toLowerCase().includes(filterQ))
          || (c.now?.synopsis?.toLowerCase().includes(filterQ))
          || (c.next?.name?.toLowerCase().includes(filterQ)));
      }
      const countries = [...new Set(filtered.map((c) => c.country))];
      const kinds = [...new Set(filtered.map((c) => c.kind))];
      json(res, 200, {
        read_at: Date.now(),
        is_old: state.isOld,
        countries,
        kinds,
        saved: [...(liveSavedByProfile.get(p.id) ?? [])],
        most_watched: [...(liveWatchedByProfile.get(p.id) ?? [])],
        channels: filtered.map(serialize),
      });
      return;
    }

    if (path.startsWith('/api/live/')) {
      const p = findProfile();
      if (!p) return;
      const tail = path.slice('/api/live/'.length).split('/');
      const chId = decodeURIComponent(tail[0]);
      const action = tail[1] ?? null;
      const ch = (state.lineChannels ?? liveChannels).find((c) => c.id === chId) ?? liveChannels.find((c) => c.id === chId);
      if (!ch) { json(res, 404, { error: 'unknown_channel' }); return; }

      if (action === 'saved' && (req.method === 'PUT' || req.method === 'DELETE')) {
        if (state.refuseLiveSave) { json(res, 500, { error: 'internal' }); return; }
        const list = liveSavedByProfile.get(p.id) ?? [];
        if (req.method === 'PUT') {
          if (!list.includes(chId)) list.unshift(chId);
          liveSavedByProfile.set(p.id, list);
          json(res, 200, { id: chId, is_saved: true });
        } else {
          liveSavedByProfile.set(p.id, list.filter((x) => x !== chId));
          json(res, 200, { id: chId, is_saved: false });
        }
        return;
      }

      if (action === 'play' && req.method === 'POST') {
        const body = await readBody(req);
        const srcIdx = Number.isInteger(body?.source) && body.source >= 0 ? body.source : 0;
        const ways = state.liveWays.get(ch.id);
        if (ways) {
          const tried = body?.tried ?? [];
          const mark = (line) => `${ch.id}:${line.source}:${line.way}`;
          if (body?.is_empty && tried.length) state.emptyLines.add(mark(tried.at(-1)));
          const left = ways
            .flatMap((count, at) => Array.from({ length: count }, (_, way) => ({ source: at, way })))
            .filter((line) => !tried.some((used) => mark(used) === mark(line)));
          const next = left.find((line) => !state.emptyLines.has(mark(line))) ?? left[0];
          state.livePlays.push({ profile: p.id, channelId: chId, source: srcIdx, tried, isEmpty: Boolean(body?.is_empty) });
          if (!next) { json(res, 503, { error: 'not_ready' }); return; }
          json(res, 200, {
            id: ch.id,
            name: ch.name,
            stream: `https://cdn.example/live-ok/${ch.id}-${next.source}-${next.way}.m3u8`,
            source: next.source,
            sources: ways.length,
            way: next.way,
          });
          return;
        }
        state.livePlays.push({ profile: p.id, channelId: chId, source: srcIdx });
        if (srcIdx >= ch.sources) { json(res, 503, { error: 'not_ready' }); return; }
        const isDead = ch.deadSources?.has(srcIdx);
        const liveUrl = typeof state.liveStreamOverride === 'function'
          ? state.liveStreamOverride(ch.id, srcIdx)
          : state.liveStreamOverride !== null
            ? state.liveStreamOverride
            : (isDead ? `https://cdn.example/live-dead/${ch.id}-${srcIdx}.m3u8` : `https://cdn.example/live-ok/${ch.id}-${srcIdx}.m3u8`);
        json(res, 200, {
          id: ch.id,
          name: ch.name,
          stream: liveUrl,
          source: srcIdx,
          sources: ch.sources,
        });
        return;
      }

      if (action === 'watched' && req.method === 'PUT') {
        state.liveWatched.push({ profile: p.id, channelId: chId });
        if (state.refuseLiveWatched) { json(res, 500, { error: 'internal' }); return; }
        const watched = liveWatchedByProfile.get(p.id) ?? [];
        if (!watched.includes(chId)) watched.unshift(chId);
        liveWatchedByProfile.set(p.id, watched);
        json(res, 200, { id: chId, ok: true });
        return;
      }
    }

    if (req.method === 'POST' && path === '/api/places') {
      const p = findProfile();
      if (!p) return;
      if (!Array.isArray(state.can) || !state.can.includes('keep')) { json(res, 404, { error: 'unknown_call' }); return; }
      const body = await readBody(req);
      if (!body || typeof body !== 'object' || !Array.isArray(body.places) || body.places.length > 50) {
        json(res, 400, { error: 'bad_request' });
        return;
      }
      const allowedPlaceKeys = new Set(['id', 'season', 'episode', 'position_ms', 'duration_ms', 'at_ms']);
      const now = Date.now();
      for (const item of body.places) {
        if (!item || typeof item !== 'object'
          || Object.keys(item).some((k) => !allowedPlaceKeys.has(k))
          || typeof item.id !== 'string' || !item.id
          || typeof item.position_ms !== 'number' || item.position_ms < 0
          || (item.duration_ms !== undefined && (typeof item.duration_ms !== 'number' || item.duration_ms < 0))
          || typeof item.at_ms !== 'number' || item.at_ms > now + 60_000 || now - item.at_ms > 60 * 24 * 60 * 60 * 1000) {
          json(res, 400, { error: 'bad_request' });
          return;
        }
      }
      let step = null;
      if (typeof state.placesPlan === 'function') step = await state.placesPlan(p, body);
      else if (Array.isArray(state.placesPlan) && state.placesPlan.length) step = state.placesPlan.shift();
      if (step === 'drop') { req.socket.destroy(); return; }
      if (step && step.status && step.status !== 200) {
        json(res, step.status, step.body ?? { error: 'internal' });
        return;
      }
      state.placesRequests.push({ profile: p.id, places: body.places, at: Date.now() });
      json(res, 200, step?.body ?? { taken: body.places.length, older: 0 });
      return;
    }

    // Playing endpoints: /api/play/{id}, /api/play/{play_id}, /choose, /reject, /report
    if (path.startsWith('/api/play/') && state.playBusy > 0) {
      state.playBusy -= 1;
      json(res, 429, { error: 'too_many_requests' }, { 'Retry-After': '1' });
      return;
    }
    if (path.startsWith('/api/play/')) {
      const p = findProfile();
      if (!p) return;
      const tail = path.slice('/api/play/'.length);
      const parts = tail.split('/');
      const head = decodeURIComponent(parts[0]);
      const action = parts[1] ?? null;

      if (req.method === 'POST' && !action) {
        const body = await readBody(req);
        if (!body || typeof body !== 'object') { json(res, 400, { error: 'bad_request' }); return; }
        // As strict as the real service: one word it does not know, and it refuses the whole question.
        const known = [
          'season', 'episode', 'early', 'refresh', 'can_play',
          ...(state.can?.includes('shown') ? ['from'] : []),
          ...(state.can?.includes('keep') ? ['keep', 'file', 'kept'] : []),
        ];
        if (Object.keys(body).some((key) => !known.includes(key))) { json(res, 400, { error: 'bad_request' }); return; }
        if (body.can_play?.tracks !== undefined && !state.can?.includes('tracks')) { json(res, 400, { error: 'bad_request' }); return; }
        if (body.keep && body.kept) { json(res, 400, { error: 'bad_request' }); return; }
        if (body.file !== undefined && !body.keep) { json(res, 400, { error: 'bad_request' }); return; }
        state.playStarts.push({ profile: p.id, titleId: head, body });
        if (state.dropTitles.has(head) || !catalog[head]) { json(res, 404, { error: 'unknown_title' }); return; }
        if (body.kept === true) {
          let step = null;
          if (typeof state.keptPlayPlan === 'function') step = await state.keptPlayPlan({ profileId: p.id, titleId: head, body });
          else if (Array.isArray(state.keptPlayPlan) && state.keptPlayPlan.length) step = state.keptPlayPlan.shift();
          if (step === 'drop') { req.socket.destroy(); return; }
          if (step?.delayMs) await new Promise((r) => { setTimeout(r, step.delayMs); });
          else if (state.keptPlayDelayMs > 0) await new Promise((r) => { setTimeout(r, state.keptPlayDelayMs); });
          if (step && step.status && step.status !== 200) {
            json(res, step.status, step.body ?? { error: 'internal' });
            return;
          }
          const playId = `play${String(playCounter++).padStart(28, '0')}`;
          const rec = {
            playId,
            profileId: p.id,
            titleId: head,
            season: body.season ?? null,
            episode: body.episode ?? null,
            early: false,
            kept: true,
            status: 'ready',
            groups: [],
            chosenId: null,
          };
          plays.set(playId, rec);
          const rawPlaceAt = step?.place_at !== undefined
            ? step.place_at
            : (typeof state.placeAt === 'function' ? state.placeAt(rec) : state.placeAt);
          const parts = step?.parts ?? (rec.season ? [
            { kind: 'recap', start_ms: 0, end_ms: 15000 },
            { kind: 'intro', start_ms: 20000, end_ms: 80000 },
            { kind: 'ads', start_ms: 120000, end_ms: 150000 },
            { kind: 'credits', start_ms: 2400000, end_ms: 2580000 },
            { kind: 'preview', start_ms: 2580000, end_ms: 2700000 },
          ] : []);
          json(res, 200, {
            status: 'ready',
            id: playId,
            title: head,
            season: rec.season,
            episode: rec.episode,
            watched_before: head === 'series-2002',
            expected_ms: head === 'movie-2003' ? 110 * 60000 : null,
            ...(rawPlaceAt !== undefined ? { place_at: rawPlaceAt } : {}),
            parts,
            chosen: null,
            stream: null,
            groups: [],
            subtitles: [],
          });
          return;
        }
        if (body.keep === true) {
          let step = null;
          if (typeof state.keepPlan === 'function') step = await state.keepPlan({ profileId: p.id, titleId: head, body });
          else if (Array.isArray(state.keepPlan) && state.keepPlan.length) step = state.keepPlan.shift();
          if (step === 'drop') { req.socket.destroy(); return; }
          if (step?.delayMs) await new Promise((r) => { setTimeout(r, step.delayMs); });
          if (step && step.status && step.status !== 200) {
            json(res, step.status, step.body ?? { error: 'internal' });
            return;
          }
          if (step && step.body) { json(res, 200, step.body); return; }
          if (state.keepNone) {
            const playId = `play${String(playCounter++).padStart(28, '0')}`;
            json(res, 200, { status: 'failed', id: playId, reason: 'no_streams' });
            return;
          }
        }
        const running = state.activeEarlyPlayId ? plays.get(state.activeEarlyPlayId) : null;
        if (body.early && (state.earlyBusy || (running?.status === 'searching' && running.profileId !== p.id))) {
          json(res, 409, { error: 'search_busy' });
          return;
        }
        if (body.early && running?.status === 'searching') running.status = 'cancelled';
        const playId = `play${String(playCounter++).padStart(28, '0')}`;
        const canPlay = body.can_play;
        const cantPlayNothing = state.forceNotPlayable
          || (canPlay && Array.isArray(canPlay.containers) && canPlay.containers.length === 0)
          || (canPlay && Array.isArray(canPlay.video) && canPlay.video.length === 0);
        const rec = {
          playId,
          profileId: p.id,
          titleId: head,
          season: body.season ?? null,
          episode: body.episode ?? null,
          early: Boolean(body.early),
          keep: Boolean(body.keep),
          keepFile: body.file ?? null,
          notPlayable: Boolean(cantPlayNothing),
          pollsLeft: state.slowPlayPolls,
          fetchSteps: !body.early && Array.isArray(state.fetchingPlan) && state.fetchingPlan.length ? state.fetchingPlan.map((s) => ({ ...s })) : null,
          status: state.slowPlayPolls > 0 ? 'searching' : (cantPlayNothing ? 'not_playable' : 'ready'),
          groups: makePlayFiles(head, body.season ?? null, body.episode ?? null),
          chosenId: body.file ?? null,
        };
        plays.set(playId, rec);
        if (body.early && rec.status === 'searching') state.activeEarlyPlayId = playId;
        if (!body.early && state.activeEarlyPlayId) {
          const old = plays.get(state.activeEarlyPlayId);
          if (old) old.status = 'cancelled';
          state.activeEarlyPlayId = null;
        }
        if (rec.status === 'searching') {
          json(res, 202, { status: 'searching', id: playId });
          return;
        }
        if (rec.fetchSteps?.length) {
          const step = rec.fetchSteps.shift();
          if (step.status === 'fetching') {
            rec.status = 'fetching';
            json(res, 200, { status: 'fetching', id: playId, since: step.since ?? Date.now(), progress: step.progress ?? null, ...(step.instead && { instead: step.instead }) });
            return;
          }
          if (step.status === 'failed') {
            rec.status = 'failed';
            json(res, 200, { status: 'failed', id: playId, reason: step.reason ?? 'no_streams' });
            return;
          }
        }
        if (rec.notPlayable) {
          json(res, 200, { status: 'not_playable', id: playId });
          return;
        }
        json(res, 200, state.versions ? versionsAnswer(rec) : buildPlayPayload(rec));
        return;
      }

      const rec = plays.get(head);
      if (!rec) { json(res, 404, { error: 'unknown_play' }); return; }

      if (req.method === 'GET' && !action) {
        if (rec.status === 'cancelled') { json(res, 200, { status: 'cancelled', id: rec.playId }); return; }
        if (rec.pollsLeft > 0) {
          rec.pollsLeft -= 1;
          if (rec.pollsLeft > 0) {
            json(res, 200, { status: 'searching', id: rec.playId });
            return;
          }
          rec.status = rec.notPlayable ? 'not_playable' : 'ready';
          if (state.activeEarlyPlayId === rec.playId) state.activeEarlyPlayId = null;
        }
        if (rec.fetchSteps?.length) {
          const step = rec.fetchSteps.shift();
          if (step.status === 'fetching') {
            rec.status = 'fetching';
            json(res, 200, { status: 'fetching', id: rec.playId, since: step.since ?? Date.now(), progress: step.progress ?? null, ...(step.instead && { instead: step.instead }) });
            return;
          }
          if (step.status === 'failed') {
            rec.status = 'failed';
            json(res, 200, { status: 'failed', id: rec.playId, reason: step.reason ?? 'no_streams' });
            return;
          }
          rec.status = 'ready';
        }
        if (rec.notPlayable) { json(res, 200, { status: 'not_playable', id: rec.playId }); return; }
        json(res, 200, state.versions ? versionsAnswer(rec) : buildPlayPayload(rec));
        return;
      }

      if (req.method === 'POST' && action === 'check') {
        const body = await readBody(req);
        state.playChecks.push({ profile: p.id, playId: rec.playId, titleId: rec.titleId, body });
        if (state.disableCheckEndpoint) {
          json(res, 404, { error: 'unknown_call' });
          return;
        }
        let step = null;
        if (typeof state.checkPlan === 'function') step = state.checkPlan(rec, body);
        else if (Array.isArray(state.checkPlan) && state.checkPlan.length) step = state.checkPlan.shift();
        if (step?.status === 'fetching') {
          rec.status = 'fetching';
          if (Array.isArray(step.nextSteps)) rec.fetchSteps = step.nextSteps.map((s) => ({ ...s }));
          json(res, 200, { status: 'fetching', id: rec.playId, since: step.since ?? Date.now(), progress: step.progress ?? null, ...(step.instead && { instead: step.instead }) });
          return;
        }
        if (step?.status === 'failed') {
          rec.status = 'failed';
          json(res, 200, { status: 'failed', id: rec.playId, reason: step.reason ?? 'no_streams' });
          return;
        }
        // Default / next file: reject the short file and hand out the next playable file.
        const fileId = body?.file ?? rec.chosenId;
        const key = `${p.id}:${rec.titleId}`;
        if (!rejectedByProfile.has(key)) rejectedByProfile.set(key, new Set());
        if (fileId) rejectedByProfile.get(key).add(fileId);
        rec.chosenId = null;
        json(res, 200, buildPlayPayload(rec));
        return;
      }

      if (req.method === 'DELETE' && !action) {
        rec.status = 'cancelled';
        if (state.activeEarlyPlayId === rec.playId) state.activeEarlyPlayId = null;
        state.cancelledPlays.push(rec.playId);
        json(res, 200, { status: 'cancelled', id: rec.playId });
        return;
      }

      if (req.method === 'POST' && action === 'next') {
        if (!Array.isArray(state.can) || !state.can.includes('next')) { json(res, 404, { error: 'unknown_call' }); return; }
        const body = await readBody(req);
        if (!body || typeof body !== 'object' || Object.keys(body).some((k) => k !== 'file')) {
          json(res, 400, { error: 'bad_request' });
          return;
        }
        if (rec.early || rec.status === 'searching') { json(res, 400, { error: 'bad_request' }); return; }
        state.nextCalls.push({ profile: p.id, playId: rec.playId, titleId: rec.titleId, file: body.file ?? null, at: Date.now() });
        let step = null;
        if (typeof state.nextPlan === 'function') step = await state.nextPlan(rec, body);
        else if (Array.isArray(state.nextPlan) && state.nextPlan.length) step = state.nextPlan.shift();
        if (step === 'drop') { req.socket.destroy(); return; }
        if (step?.delayMs) await new Promise((r) => { setTimeout(r, step.delayMs); });
        if (step && step.status && step.status !== 200) {
          json(res, step.status, step.body ?? { error: 'internal' }, step.headers ?? {});
          return;
        }
        if (step && step.body) { json(res, 200, step.body); return; }
        if (state.nextDelayMs) await new Promise((r) => { setTimeout(r, state.nextDelayMs); });

        const all = rec.groups.flatMap((g) => g.files);
        const refused = rejectedByProfile.get(`${rec.profileId}:${rec.titleId}`) ?? new Set();
        const isThere = (f) => f.is_instant && !state.pretenders.includes(f.id);
        let candidate = null;
        if (body.file != null) {
          const found = all.find((f) => f.id === body.file);
          if (!found) { json(res, 400, { error: 'bad_request' }); return; }
          if (!isThere(found)) { json(res, 200, { id: rec.playId, status: 'none' }); return; }
          candidate = found;
        } else {
          const isOut = (f) => f.id === rec.chosenId || refused.has(f.id) || rec.leftOut?.has(f.id);
          candidate = all.find((f) => isThere(f) && !isOut(f)) ?? null;
          if (!candidate) { json(res, 200, { id: rec.playId, status: 'none' }); return; }
        }
        const prevChosen = rec.chosenId;
        rec.chosenId = candidate.id;
        const payload = buildPlayPayload(rec);
        rec.chosenId = prevChosen;
        rec.prepared = rec.prepared ?? new Set();
        rec.prepared.add(candidate.id);
        json(res, 200, payload);
        return;
      }

      if (req.method === 'POST' && action === 'choose') {
        const body = await readBody(req);
        rec.chosenId = body?.file ?? rec.chosenId;
        state.chooses.push({ titleId: rec.titleId, ...body });
        if (state.versions) {
          rec.leftOut?.delete(rec.chosenId);
          rejectedByProfile.get(`${p.id}:${rec.titleId}`)?.delete(rec.chosenId);
        }
        json(res, 200, state.versions ? versionsAnswer(rec) : buildPlayPayload(rec));
        return;
      }

      if (req.method === 'POST' && action === 'reject') {
        const body = await readBody(req);
        const fileId = body?.file ?? rec.chosenId;
        const key = `${p.id}:${rec.titleId}`;
        // The real service refuses a field it does not know.
        if (body?.once !== undefined && !state.can?.includes('reject_once')) { json(res, 400, { error: 'bad_request' }); return; }
        state.rejects.push({ titleId: rec.titleId, ...body });
        if (body?.once) {
          rec.leftOut = new Set([...(rec.leftOut ?? []), fileId]);
        } else {
          if (!rejectedByProfile.has(key)) rejectedByProfile.set(key, new Set());
          if (fileId) rejectedByProfile.get(key).add(fileId);
        }
        rec.chosenId = null;
        const payload = state.versions ? versionsAnswer(rec, fileId) : buildPlayPayload(rec);
        const alreadyPrepared = payload.status === 'ready' && rec.prepared?.has(payload.chosen);
        if (state.rejectDelayMs && !alreadyPrepared) await new Promise((r) => { setTimeout(r, state.rejectDelayMs); });
        json(res, 200, payload);
        return;
      }

      if (req.method === 'POST' && action === 'report') {
        const body = await readBody(req);
        if (typeof state.reportPlan === 'function') {
          const outcome = state.reportPlan(rec, body, req);
          if (outcome === 'drop') { req.socket.destroy(); return; }
          if (outcome && typeof outcome === 'object') {
            json(res, outcome.status, outcome.body ?? { error: 'bad_request' });
            return;
          }
        }
        state.reports.push({ profile: p.id, playId: rec.playId, titleId: rec.titleId, ...body });
        json(res, 200, { ok: true });
        return;
      }
    }

    if (req.method === 'GET' && path === '/api/search') {
      const p = findProfile();
      if (!p) return;
      const lang = p.settings.language;
      const q = parsed.searchParams.get('q');
      const genre = parsed.searchParams.get('genre');
      const word = parsed.searchParams.get('word');
      const quick = parsed.searchParams.get('quick') === '1';
      if (state.searchBuilder) {
        const built = await state.searchBuilder({ profileId: p.id, lang, q, genre, word, quick, buildTitlesMap, allIds, catalog, req });
        if (res.writableEnded) return;
        if (built) { json(res, 200, built); return; }
      }
      if (word) {
        const isGenre = word.startsWith('genre-');
        const g = isGenre ? word.slice(6).toLowerCase() : null;
        const matches = g ? allIds.filter((id) => catalog[id].genres.includes(g)) : [];
        const wordObj = isGenre ? { id: word, genre: g } : { id: word, name: word };
        json(res, 200, {
          is_complete: true,
          words: [],
          rows: matches.length ? [{ id: `word-${word}`, name: { key: 'search_word', words: [wordObj] }, titles: matches }] : [],
          genres: [],
          titles: buildTitlesMap(matches, lang, false),
        });
        return;
      }
      if (q) {
        const lower = q.toLowerCase();
        const matches = allIds.filter((id) => catalog[id].name.toLowerCase().includes(lower) || (catalog[id].cast ?? []).some((c) => c.toLowerCase().includes(lower)));
        json(res, 200, {
          is_complete: true,
          words: [],
          rows: matches.length ? [{ id: 'results', name: { key: 'search_results' }, titles: matches }] : [],
          genres: [],
          titles: buildTitlesMap(matches, lang, false),
        });
        return;
      }
      if (genre) {
        const matches = allIds.filter((id) => catalog[id].genres.includes(genre.toLowerCase()));
        json(res, 200, {
          rows: matches.length ? [{ id: `genre-${genre}`, name: { key: 'highly_rated_genre', values: { genre } }, titles: matches }] : [],
          titles: buildTitlesMap(matches, lang, false),
        });
        return;
      }
      const popular = ['movie-2001', 'series-2002', 'series-2005', 'movie-2004'];
      const genres = state.searchGenres ?? [
        { genre: 'sci-fi', face: 'series-2005' },
        { genre: 'crime', face: 'series-2002' },
        { genre: 'western', face: 'movie-2004' },
        { genre: 'tv-movie', face: 'series-2006' },
      ];
      const ids = [...new Set([...popular, ...genres.map((g) => g.face)])];
      json(res, 200, {
        rows: [{ id: 'popular', name: { key: 'popular_now' }, titles: popular }],
        genres,
        titles: buildTitlesMap(ids, lang, false),
      });
      return;
    }

    if (req.method === 'GET' && path === '/api/saved') {
      const p = findProfile();
      if (!p) return;
      const lang = p.settings.language;
      if (state.savedBuilder) {
        json(res, 200, state.savedBuilder(p.id, lang, buildTitlesMap));
        return;
      }
      const dislikedSet = dislikedTitlesByProfile.get(p.id) ?? new Set();
      const savedList = [...(savedByProfile.get(p.id) ?? [])];
      if (!savedList.length) {
        json(res, 200, { rows: [], titles: {} });
        return;
      }
      const rows = [
        { id: 'saved', name: { key: 'saved' }, titles: [...savedList] },
        ...(savedList.includes('movie-2001') ? [{ id: 'saved-movie-2001', name: { key: 'because_you_saved', values: { id: 'movie-2001', title: 'The Lantern Maker' } }, titles: ['movie-2007', 'movie-2008', 'movie-2009', 'movie-2010'].filter((id) => !dislikedSet.has(id)) }] : []),
      ].filter((r) => r.titles.length > 0);
      const ids = [...new Set(rows.flatMap((r) => r.titles))];
      json(res, 200, { rows, titles: buildTitlesMap(ids, lang, false) });
      return;
    }

    if (req.method === 'GET' && path === '/api/pick') {
      const p = findProfile();
      if (!p) return;
      const lang = p.settings.language;
      const dislikedSet = dislikedTitlesByProfile.get(p.id) ?? new Set();
      const picks = (state.pickBuilder ? state.pickBuilder(p.id) : ['movie-2001', 'series-2005', 'movie-2004', 'movie-2007']).filter((id) => !dislikedSet.has(id));
      json(res, 200, { picks, titles: buildTitlesMap(picks, lang, false) });
      return;
    }

    if (path === '/api/settings') {
      const p = findProfile();
      if (!p) return;
      if (req.method === 'GET') {
        json(res, 200, p.settings);
        return;
      }
      if (req.method === 'PUT') {
        const body = await readBody(req);
        if (!body || typeof body !== 'object') { json(res, 400, { error: 'bad_request' }); return; }
        const validSize = ['small', 'medium', 'large'].includes(body.subtitle_size);
        const validAudio = Array.isArray(body.audio) && body.audio.length >= 1 && body.audio.length <= 10
          && body.audio.every((c) => c === 'original' || validLangCodes.has(c));
        const validSubs = Array.isArray(body.subtitles) && body.subtitles.length <= 10
          && body.subtitles.every((c) => validLangCodes.has(c));
        const validAsk = Number.isInteger(body.ask_after) && body.ask_after >= 0 && body.ask_after <= 10;
        const validFaceName = (v) => typeof v === 'string' && /^[a-z][a-z0-9-]{0,23}$/.test(v) && !/--|-$/.test(v);
        const validFace = body.face === undefined || (body.face && typeof body.face === 'object' && validFaceName(body.face.animal) && validFaceName(body.face.colour));
        if (!validLangCodes.has(body.language) || typeof body.trailers !== 'boolean' || typeof body.subtitles_on !== 'boolean' || !validSize || !validAudio || !validSubs || !validAsk || !validFace) {
          json(res, 400, { error: 'bad_request' });
          return;
        }
        state.lastSettingsPut = body;
        p.settings = {
          language: body.language,
          trailers: body.trailers,
          ask_after: body.ask_after,
          audio: body.audio,
          subtitles: body.subtitles,
          subtitles_on: body.subtitles_on,
          subtitle_size: body.subtitle_size,
          ...(body.face ? { face: body.face } : {}),
        };
        json(res, 200, p.settings);
        return;
      }
    }

    if (req.method === 'GET' && path === '/api/health') {
      json(res, 200, {
        is_ok: !state.isOld,
        is_old: state.isOld,
        ...(Array.isArray(state.can) ? { can: [...state.can] } : {}),
        aiostreams: { is_ok: !state.isOld, condition: state.isOld ? 'paused' : 'fine', last_error: null },
        tmdb: { is_ok: true, condition: 'fine', last_error: null },
        ratings_hours_old: 0,
        titles: allIds.length,
        profiles: profiles.filter((p) => !p.is_locked).map((p) => ({ id: p.id, read_minutes_ago: 0, has_all_rows: !state.notReadyProfiles.has(p.id) })),
      });
      return;
    }

    json(res, 404, { error: 'unknown_call' });
  });

  // Node's own fetch trips over a connection it let go of after four quiet seconds; keep them until the end.
  server.keepAliveTimeout = 600_000;
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  const origin = `http://127.0.0.1:${port}`;

  return {
    origin,
    state,
    allIds,
    profilesByHousehold,
    liveChannels,
    issueToken(household = 'maple') {
      const token = String(tokenCounter++).padStart(64, 'b');
      tokens.set(token, household);
      return token;
    },
    revokeTokens() { tokens.clear(); },
    close: () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }),
  };
}
