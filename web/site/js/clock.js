// What time it is at the service. A television's own clock can be an hour wrong, and what is on now depends on it.
const LATE_MS = 20000; // less than this is only the way an answer took
let ahead = 0;

// Every fresh answer about live TV says what time it was there.
export function noteClock(ms) {
  if (!Number.isFinite(ms)) return;
  const off = ms - Date.now();
  ahead = Math.abs(off) > LATE_MS ? off : 0;
}

export const aheadMs = () => ahead;
export const liveNow = () => Date.now() + ahead;
