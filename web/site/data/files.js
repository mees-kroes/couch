// MOCKED. The video files and subtitles that a search would find for a movie or an episode. The names of the places are invented.
// Only what a viewer needs to choose is here. Names of files, codecs and sizes stay behind in the real service.
const HOW_MANY = { '4K': 5, 'Full HD': 14, HD: 6, SD: 2 };
const FROM = ['Lantern', 'Meadow', 'Harbour', 'Quarry'];
// Subtitles in the best file of each quality, and in the others.
const FIRST = { '4K': ['en', 'nl', 'de', 'fr', 'es', 'it', 'pl'], 'Full HD': ['nl', 'en', 'de'], HD: ['en', 'nl', 'es', 'pt'], SD: ['en'] };
const OTHERS = [['en'], ['en', 'nl'], ['en', 'es', 'pt'], ['nl', 'en', 'de', 'fr'], ['en', 'fr']];

const NO_4K = ['sintel'];
const NO_DUTCH = ['charge'];
const UNSURE_DUTCH = ['fathom-line'];
const FAILS = { 'orbital-horizon': 'HD' }; // the best file of this quality does not start

// inside: in the video file itself. exact: made for exactly this file. lined: lined up with the file by a program.
const LOOSE = {
  nl: [['exact'], ['lined'], ['lined', false]],
  en: [['exact'], ['lined']],
  de: [['exact']], fr: [['exact']], es: [['lined']], it: [['lined']], pt: [['lined']], pl: [['lined', false]],
  tr: [['lined', false]], uk: [['lined', false]], ar: [['lined']], ja: [['exact']], ko: [['exact']],
};

// Mocked spoken language for previewing audio selection, plus titles that also carry a Dutch voice track.
const ORIGINAL = { 'coffee-run': 'ko', 'epoque-of-light': 'ja' };
const DUTCH_VOICE = ['spring', 'big-buck-bunny', 'caminandes', 'wing-it'];
export const originalOf = (id) => ORIGINAL[id] ?? 'en';

// kind: 'main', or something that is never picked by itself. Here it even comes first in some files.
function audioOf(id, n) {
  const original = originalOf(id);
  const spoken = [original, ...original === 'en' ? [] : ['en'], ...DUTCH_VOICE.includes(id) ? ['nl'] : [], ...n % 4 === 3 ? ['de'] : []];
  const main = [...new Set(spoken)].map((language) => ({ language, kind: 'main' }));
  return n % 2 ? main : [{ language: 'en', kind: 'commentary' }, ...main, { language: 'en', kind: 'described' }];
}

const keyOf = ({ id, s, e }) => (s ? `${id}/${s}/${e}` : id);
const allowed = (id, languages) => (NO_DUTCH.includes(id) || UNSURE_DUTCH.includes(id) ? languages.filter((l) => l !== 'nl') : languages);

// picture: which of two files looks better. fails: only in this sample, to show what happens then.
export function videoFiles(route) {
  const { id } = route;
  return Object.entries(HOW_MANY).filter(([quality]) => quality !== '4K' || !NO_4K.includes(id)).flatMap(([quality, count], q) => Array.from({ length: count }, (_, n) => ({
    id: `${keyOf(route)}|${quality}|${n}`,
    quality,
    hdr: quality === '4K' && n % 2 === 0,
    from: FROM[(n * 3 + q) % FROM.length],
    instant: quality !== 'SD' && n % 3 !== 1,
    languages: allowed(id, n ? OTHERS[(n + q) % OTHERS.length] : FIRST[quality]),
    audio: audioOf(id, n),
    picture: count - n,
    fails: FAILS[id] === quality && n === 0,
  }))).reverse();
}

export function subtitleFiles(route) {
  const { id } = route;
  return Object.entries(LOOSE).filter(([language]) => language !== 'nl' || !NO_DUTCH.includes(id)).flatMap(([language, files]) => (
    (language === 'nl' && UNSURE_DUTCH.includes(id) ? [['lined', false], ['lined', false]] : files).map(([how, sure = true], n) => ({ id: `${keyOf(route)}|${language}|${n}`, language, how, sure }))));
}

// What the sample player shows as a subtitle, to try out the language and the size.
export const CUES = {
  nl: 'Zo zien de ondertitels eruit.',
  en: 'This is what the subtitles look like.',
  de: 'So sehen die Untertitel aus.',
  fr: 'Voici à quoi ressemblent les sous-titres.',
  es: 'Así se ven los subtítulos.',
  it: 'Ecco come appaiono i sottotitoli.',
  pt: 'É assim que ficam as legendas.',
  pl: 'Tak wyglądają napisy.',
  tr: 'Altyazılar böyle görünüyor.',
  uk: 'Ось так виглядають субтитри.',
  ar: 'هكذا تبدو الترجمة.',
  ja: '字幕はこのように表示されます。',
  ko: '자막은 이렇게 보입니다.',
};
