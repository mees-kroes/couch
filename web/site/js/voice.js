// Voice search bridge over window.CouchAndroid and window.__couchPlayerDispatch. No DOM in here.
// Outside the Android app or in an older app without these methods, everything is false or a no-op.
// Never keeps recognised words longer than needed, and never writes words to the logbook (diary.js).
import './couch-player.js';
import { diary } from './diary.js';

let active = null;
let refused = false;

function androidVoice() {
  const a = globalThis.CouchAndroid;
  if (!a || typeof a.canListen !== 'function' || typeof a.listen !== 'function' || typeof a.stopListening !== 'function') {
    return null;
  }
  return a;
}

function clearActive() {
  if (!active) return;
  const unsub = active.unsub;
  active = null;
  try { unsub?.(); } catch { /* ignore */ }
}

export function canListen() {
  const a = androidVoice();
  if (!a) return false;
  try {
    return Boolean(a.canListen());
  } catch {
    return false;
  }
}

export function wasRefused() {
  return refused;
}

export function listen(language, on) {
  const a = androidVoice();
  if (!a || !canListen()) return false;
  clearActive();

  const bridge = globalThis.CouchBridge;
  if (!bridge || typeof bridge.on !== 'function') return false;

  const session = { on, unsub: null };
  active = session;
  session.unsub = bridge.on('voice', (payload) => {
    if (active !== session) return;
    const state = payload?.state;
    if (state === 'listening') {
      refused = false;
      session.on?.({ state: 'listening' });
      return;
    }
    if (state === 'heard') {
      refused = false;
      const text = typeof payload.text === 'string' ? payload.text : '';
      const isFinal = Boolean(payload.final);
      if (isFinal) {
        clearActive();
        diary.step('search.voice', 'search', 'heard');
      }
      session.on?.({ state: 'heard', text, final: isFinal });
      return;
    }
    if (state === 'off') {
      const why = typeof payload.why === 'string' ? payload.why : 'failed';
      clearActive();
      if (why === 'refused') refused = true;
      if (why === 'silence' || why === 'refused' || why === 'failed') {
        diary.step('search.voice', 'search', why);
      }
      session.on?.({ state: 'off', why });
    }
  });

  try {
    a.listen(String(language || 'en'));
    return true;
  } catch {
    if (active === session) clearActive();
    return false;
  }
}

export function stopListening() {
  clearActive();
  const a = androidVoice();
  if (!a) return;
  try {
    a.stopListening();
  } catch { /* ignore */ }
}

export function resetVoice() {
  clearActive();
  refused = false;
}
