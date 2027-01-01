// MOCKED. Where the intro, the recap and the ads are, for the shows where the service knows. Seconds from the start.
// Of any other show or movie there is no such data, and then nothing shows. The credits are in credits.js.
const KNOWN = {
  'orbital-horizon': { recap: [0, 55], intro: [130, 215], ad: 0.55, preview: 30 }, // Alex is halfway this one
  'iron-meridian': { recap: [0, 40], intro: [95, 140], ad: 0.5, preview: 20 }, // and has not begun this one
};
const AD_S = 60;

// total: the length of the episode in seconds. Returns [{ kind, start, end }] in order, without the credits.
export function partsIn({ id }, total) {
  const known = KNOWN[id];
  if (!known) return [];
  const ad = Math.round(total * known.ad);
  return [
    { kind: 'recap', start: known.recap[0], end: known.recap[1] },
    { kind: 'intro', start: known.intro[0], end: known.intro[1] },
    { kind: 'ad', start: ad, end: ad + AD_S },
    { kind: 'preview', start: total - known.preview, end: total },
  ].filter((part) => part.start < part.end && part.end <= total);
}
