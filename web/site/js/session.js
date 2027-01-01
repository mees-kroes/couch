// What the app remembers between leaving and coming back. No DOM in here.

// PROVISIONAL. How long the last page still shows behind "Who's watching".
export const RECENT_MS = 4 * 60 * 60 * 1000;

export const HOME = { route: { name: 'home' }, snap: null };

// stack: the open screens from Home to the current one, each with its focus position.
export const makeSession = (profileId, stack, titleId, now) => ({ profileId, stack, titleId: titleId ?? null, at: now });

export function isRecent(session, now) {
  if (!session || !Number.isFinite(session.at)) return false;
  const age = now - session.at;
  return age >= 0 && age < RECENT_MS;
}

export function backdropTitle(session, now) {
  return session?.titleId && isRecent(session, now) ? session.titleId : null;
}

// The same person gets every screen back (within RECENT_MS when a clock is given). Anyone else starts on their own Home.
export function stackFor(session, profileId, now = null) {
  if (session?.profileId !== profileId || !session.stack?.length) return [HOME];
  if (now != null && !isRecent(session, now)) return [HOME];
  return session.stack;
}

// The last user first, then everyone else in their usual order.
export const openingOrder = (session, ids) =>
  [...ids].sort((a, b) => (b === session?.profileId) - (a === session?.profileId));
