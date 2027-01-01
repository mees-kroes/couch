// Invented channels and programmes. Each guide list repeats from midnight, so there is always a now and a next.
// Reflects a real account: messy group names, duplicate entries, channels without a guide, other countries, and one that fails.
export const CHANNELS = [
  // NL — General (5 unique + 1 duplicate)
  { id: 'harbour-one', name: 'Harbour One', mark: 'H1', color: '#d96b43', group: 'NL| GENERAL HD/4K', shows: [['The Morning Table', 90], ['Midday News', 30], ['Two Streets Over', 60], ['The Long Garden', 60]] },
  { id: 'harbour-one-4k', name: 'Harbour One 4K', mark: 'H1', color: '#d96b43', group: 'NL| GENERAL 4K', shows: [['The Morning Table', 90], ['Midday News', 30], ['Two Streets Over', 60], ['The Long Garden', 60]] },
  { id: 'northlight', name: 'Northlight', mark: 'NL', color: '#4d8bc9', group: 'NL| GENERAL HD/4K', shows: [['Cold Shoreline', 60], ['Inspector Vane', 90], ['Late Report', 30]] },
  { id: 'canal-three', name: 'Canal Three', mark: 'C3', color: '#c48f3d', group: 'NL| GENERAL HD', shows: [['Kitchen Bench', 60], ['Town Quiz', 45], ['Evening Guests', 75]] },
  { id: 'bridge-tv', name: 'Bridge TV', mark: 'BR', color: '#6b9e78', group: 'NL| GENERAL HD', shows: [['Sunday Walk', 60], ['Open Studio', 60], ['The Repair Shed', 60]] },
  { id: 'windmill-plus', name: 'Windmill Plus', mark: 'WM', color: '#8d7ec2', group: 'NL| GENERAL', shows: [] },

  // NL — Sport (4 unique + 1 duplicate without guide placed first to test preference for guided copy)
  { id: 'open-field-raw', name: 'Open Field Sport RAW', mark: 'OF', color: '#4ea865', group: 'NL| SPORT RAW', shows: [] },
  { id: 'open-field', name: 'Open Field Sport', mark: 'OF', color: '#4ea865', group: 'NL| SPORT HD/4K', shows: [['League Highlights', 60], ['Live: Eastport v Halden', 120], ['The Dugout', 60]] },
  { id: 'track-two', name: 'Track Two', mark: 'T2', color: '#d45858', group: 'NL| SPORT HD/4K', shows: [['Morning Laps', 60], ['Grand Tour Stage 4', 120], ['Paddock Talk', 60]] },
  { id: 'velodrome', name: 'Velodrome Live', mark: 'VL', color: '#3b9ea6', group: 'NL| SPORT HD', shows: [] },
  { id: 'canal-sport', name: 'Canal Sport', mark: 'CS', color: '#d17b3f', group: 'NL| SPORT HD/4K', fails: true, shows: [['Match Replay', 90], ['Rowing Cup', 90], ['Scoreboard', 60]] },

  // NL — Movies and series (4 unique + 1 duplicate)
  { id: 'matinee', name: 'Matinee', mark: 'MT', color: '#c76177', group: 'NL| FILMS & SERIES HD/4K', shows: [['The Lighthouse Road', 120], ['A Quiet Winter', 105], ['Shorts', 15]] },
  { id: 'matinee-hd', name: 'Matinee HD', mark: 'MT', color: '#c76177', group: 'NL| MOVIES HD', shows: [['The Lighthouse Road', 120], ['A Quiet Winter', 105], ['Shorts', 15]] },
  { id: 'lantern-drama', name: 'Lantern Drama', mark: 'LD', color: '#8c6bb1', group: 'NL| FILMS & SERIES HD', shows: [['House of Glass', 60], ['The Harbourmaster', 60], ['Winter Letters', 60]] },
  { id: 'silver-reel', name: 'Silver Reel', mark: 'SR', color: '#b8944f', group: 'NL| FILMS & SERIES HD/4K', shows: [['The Glass Ferry', 120], ['Night Train South', 120]] },
  { id: 'late-feature', name: 'Late Feature', mark: 'LF', color: '#7087a6', group: 'NL| MOVIES', shows: [] },

  // NL — Kids (4 unique)
  { id: 'little-lantern', name: 'Little Lantern', mark: 'LL', color: '#e09b3e', group: 'NL| KIDS HD', shows: [['Pip and the Kite', 15], ['Moss Village', 15], ['The Button Band', 30]] },
  { id: 'paper-kite', name: 'Paper Kite', mark: 'PK', color: '#58b3a8', group: 'NL| KIDS HD', shows: [['Cloud Harbour', 30], ['Milo Builds a Boat', 30], ['Bramble Woods', 30]] },
  { id: 'pebble-club', name: 'Pebble Club', mark: 'PC', color: '#d96b8c', group: 'NL| KIDS HD', shows: [['Tiny Bakers', 30], ['The Red Bus', 30], ['Paper Stars', 30]] },
  { id: 'storybook', name: 'Storybook TV', mark: 'SB', color: '#7ea859', group: 'NL| KIDS', shows: [] },

  // NL — News (3 unique)
  { id: 'civic-news', name: 'Civic News', mark: 'CN', color: '#c94c4c', group: 'NL| NEWS HD', shows: [['News Hour', 60], ['The Briefing', 30], ['World in Focus', 30]] },
  { id: 'hour-twenty', name: 'Hour Twenty', mark: 'H20', color: '#4f7cb8', group: 'NL| NEWS HD/4K', shows: [['Headlines', 30], ['Capital Desk', 60], ['Weather & Sea', 30]] },
  { id: 'market-desk', name: 'Market Desk', mark: 'MD', color: '#5b8c7c', group: 'NL| NEWS', shows: [] },

  // NL — Documentaries (4 unique)
  { id: 'wild-hours', name: 'Wild Hours', mark: 'WH', color: '#599e5b', group: 'NL| DOCUMENTARIES HD/4K', shows: [['River Otters', 60], ['Above the Treeline', 60], ['Night Birds', 60]] },
  { id: 'workshop', name: 'Workshop', mark: 'WS', color: '#b57b4a', group: 'NL| DOCUMENTARIES HD', shows: [['Restored', 60], ['Small Houses', 30], ['The Bread Room', 30]] },
  { id: 'deep-archive', name: 'Deep Archive', mark: 'DA', color: '#6b7db3', group: 'NL| DOCUMENTARIES HD', shows: [['Old Bridges', 60], ['Maps of the North', 60], ['Railways of 1950', 60]] },
  { id: 'atlas-frame', name: 'Atlas Frame', mark: 'AF', color: '#4b9aa3', group: 'NL| DOCUMENTARIES', shows: [] },

  // NL — Music (3 unique)
  { id: 'after-dark', name: 'After Dark Music', mark: 'AD', color: '#9c66b8', group: 'NL| MUSIC HD', shows: [['Live at the Foundry', 90], ['Slow Records', 90]] },
  { id: 'vinyl-room', name: 'Vinyl Room', mark: 'VR', color: '#cf6f4e', group: 'NL| MUSIC HD', shows: [['B-Sides', 60], ['Acoustic Session', 60], ['Evening Jazz', 60]] },
  { id: 'concert-hall', name: 'Concert Hall', mark: 'CH', color: '#bfa15a', group: 'NL| MUSIC', shows: [] },

  // NL — Regional (3 unique)
  { id: 'delta-local', name: 'Delta Local', mark: 'DL', color: '#4d96a8', group: 'NL| REGIONAL', shows: [['Harbour Bulletin', 30], ['Market Morning', 60], ['Village Rounds', 30]] },
  { id: 'polder-tv', name: 'Polder TV', mark: 'PT', color: '#6e9c5e', group: 'NL| REGIONAL', shows: [] },
  { id: 'heathland-tv', name: 'Heathland TV', mark: 'HL', color: '#9e7694', group: 'NL| REGIONAL', shows: [] },

  // BE — Belgium (5 unique + 1 duplicate)
  { id: 'scheldt-one', name: 'Scheldt One', mark: 'S1', color: '#d4873f', group: 'BE| GENERAL HD/4K', shows: [['Morning Square', 60], ['Midday Journal', 30], ['The Baker’s Street', 90]] },
  { id: 'scheldt-one-hd', name: 'Scheldt One HD', mark: 'S1', color: '#d4873f', group: 'BE| GENERAL', shows: [['Morning Square', 60], ['Midday Journal', 30], ['The Baker’s Street', 90]] },
  { id: 'flanders-two', name: 'Flanders Two', mark: 'F2', color: '#5882b8', group: 'BE| GENERAL HD', shows: [['Evening Talk', 60], ['Antwerp Walks', 60], ['Late Edition', 60]] },
  { id: 'cobble-sport', name: 'Cobble Sport', mark: 'CB', color: '#4ea36a', group: 'BE| SPORT HD/4K', shows: [['Spring Classic', 120], ['Studio Sprint', 60]] },
  { id: 'belfry-kids', name: 'Belfry Kids', mark: 'BK', color: '#d67085', group: 'BE| KIDS', shows: [] },
  { id: 'brussels-report', name: 'Brussels Report', mark: 'BRN', color: '#bf5454', group: 'BE| NEWS HD', shows: [] },

  // DE — Germany (5 unique)
  { id: 'rhine-one', name: 'Rhine One', mark: 'R1', color: '#4c7db5', group: 'DE| GENERAL HD/4K', shows: [['Morning Magazine', 90], ['River Stories', 60], ['Evening Round', 90]] },
  { id: 'linden-tv', name: 'Linden TV', mark: 'LN', color: '#6a9e6c', group: 'DE| GENERAL HD', shows: [['Garden Notebook', 60], ['City Portraits', 60], ['Night News', 60]] },
  { id: 'alpine-sport', name: 'Alpine Sport', mark: 'AS', color: '#d4634c', group: 'DE| SPORT HD/4K', shows: [['Downhill Cup', 90], ['Stadium Live', 90]] },
  { id: 'kino-haus', name: 'Kino Haus', mark: 'KH', color: '#a870a0', group: 'DE| FILMS & SERIES HD', shows: [] },
  { id: 'takt-music', name: 'Takt Music', mark: 'TM', color: '#c49b45', group: 'DE| MUSIC', shows: [] },
];

// What a programme looks like: the free pictures of art/ (makers and licences in art/CREDITS.md). Without one the tile shows the channel's mark.
const LOOKS = {
  'The Morning Table': 'still/caminandes-1-2', 'Midday News': 'hero/orbital-horizon', 'Two Streets Over': 'hero/charge', 'The Long Garden': 'hero/pollen-and-wing',
  'Cold Shoreline': 'still/caldera-and-ice-2-2', 'Inspector Vane': 'hero/elephants-dream', 'Late Report': 'still/orbital-horizon-1-9',
  'Kitchen Bench': 'still/epoque-of-light-1-4', 'Town Quiz': 'hero/glass-half', 'Evening Guests': 'still/epoque-of-light-1-1',
  'Sunday Walk': 'still/epoque-of-light-1-2', 'Open Studio': 'hero/epoque-of-light', 'The Repair Shed': 'still/iron-meridian-1-2',
  'League Highlights': 'hero/coffee-run', 'Morning Laps': 'still/caminandes-1-1', 'Grand Tour Stage 4': 'hero/caldera-and-ice', 'Paddock Talk': 'hero/wing-it', 'Rowing Cup': 'still/epoque-of-light-2-1',
  'The Lighthouse Road': 'hero/sintel', 'A Quiet Winter': 'hero/spring', Shorts: 'hero/sprite-fright',
  'House of Glass': 'hero/charge', 'The Harbourmaster': 'still/epoque-of-light-2-2', 'Winter Letters': 'still/epoque-of-light-1-3',
  'The Glass Ferry': 'hero/singularity', 'Night Train South': 'hero/tears-of-steel',
  'Pip and the Kite': 'hero/hero', 'Moss Village': 'hero/big-buck-bunny', 'The Button Band': 'hero/cosmos-laundromat',
  'Cloud Harbour': 'hero/singularity', 'Milo Builds a Boat': 'hero/the-daily-dweebs', 'Bramble Woods': 'hero/sprite-fright',
  'Tiny Bakers': 'still/caminandes-1-3', 'The Red Bus': 'hero/caminandes', 'Paper Stars': 'hero/wing-it',
  'World in Focus': 'still/orbital-horizon-1-5', 'Weather & Sea': 'still/orbital-horizon-1-6',
  'River Otters': 'still/fathom-line-1-2', 'Above the Treeline': 'still/caldera-and-ice-2-1', 'Night Birds': 'hero/farther-light',
  Restored: 'still/epoque-of-light-2-4', 'Old Bridges': 'still/epoque-of-light-2-3', 'Maps of the North': 'still/caldera-and-ice-2-3',
  'Slow Records': 'still/farther-light-1-3', 'Harbour Bulletin': 'still/epoque-of-light-2-2', 'Market Morning': 'still/pollen-and-wing-1-2',
  'River Stories': 'still/orbital-horizon-1-4', 'Garden Notebook': 'still/pollen-and-wing-2-1', 'City Portraits': 'still/orbital-horizon-1-9', 'Downhill Cup': 'still/caldera-and-ice-1-2',
};
for (const { shows } of CHANNELS) for (const show of shows) if (LOOKS[show[0]]) show.push(`art/${LOOKS[show[0]]}.jpg`);
