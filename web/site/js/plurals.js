// Which plural form a number takes, per group of languages (CLDR integer cardinal rules). No DOM in here.
const int = (n) => Math.abs(Math.trunc(Number(n) || 0));

const GROUPS = {
  // English, Dutch, German, Spanish, Italian, Portuguese, Albanian, Greek, Swedish, Danish, Norwegian, Finnish.
  oneOther: (n) => (int(n) === 1 ? 'one' : 'other'),
  // Turkish, Hungarian: nouns keep one form after numbers.
  otherOnly: () => 'other',
  // French: 0 and 1 take singular.
  zeroOne: (n) => (int(n) <= 1 ? 'one' : 'other'),
  // Polish: 1; ends in 2-4 (not 12-14); everything else (including 0 and 21).
  polish: (n) => {
    const i = int(n);
    if (i === 1) return 'one';
    const m10 = i % 10;
    const m100 = i % 100;
    return m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? 'few' : 'many';
  },
  // Russian, Ukrainian: ends in 1 (not 11); ends in 2-4 (not 12-14); everything else.
  eastSlavic: (n) => {
    const i = int(n);
    const m10 = i % 10;
    const m100 = i % 100;
    if (m10 === 1 && m100 !== 11) return 'one';
    return m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? 'few' : 'many';
  },
  // Czech: 1; 2-4; everything else (0, 5+).
  czech: (n) => {
    const i = int(n);
    return i === 1 ? 'one' : i >= 2 && i <= 4 ? 'few' : 'other';
  },
  // Romanian: 1; 0 or ends in 01-19 (no "de"); everything else (takes "de").
  romanian: (n) => {
    const i = int(n);
    if (i === 1) return 'one';
    const m100 = i % 100;
    return i === 0 || (m100 >= 1 && m100 <= 19) ? 'few' : 'other';
  },
};

const BY_LANGUAGE = {
  fr: GROUPS.zeroOne,
  pl: GROUPS.polish,
  ru: GROUPS.eastSlavic,
  uk: GROUPS.eastSlavic,
  cs: GROUPS.czech,
  ro: GROUPS.romanian,
  tr: GROUPS.otherOnly,
  hu: GROUPS.otherOnly,
};

export const pluralOf = (code) => (Object.prototype.hasOwnProperty.call(BY_LANGUAGE, code) ? BY_LANGUAGE[code] : GROUPS.oneOther);
