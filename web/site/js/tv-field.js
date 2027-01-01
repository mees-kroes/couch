// One text field for a TV, used by Search and Household code.
// The remote stands on the box (div); OK moves browser focus to the real <input> inside so the OS keyboard opens.
import { onKeyboard } from './bridge.js';
import { el } from './dom.js';

const REOPEN_IDLE_MS = 1000;
const LEAVING_MS = 400; // the keyboard of a moment ago may still be on its way out
const LOST_MS = 1000; // a field that loses its letters this soon after opening gets them back
const LOST_WAIT_MS = 80;
const SETTLE_MS = 1500; // for such a field the keyboard may come, go and come again by itself in this time
const GONE_WAIT_MS = 600;
const SAMSUNG_DONE = 65376;
const SAMSUNG_CANCEL = 65385;
const SAMSUNG_BACK = 10009;
const BACK_KEYS = new Set(['Escape', 'GoBack', 'BrowserBack', 'XF86Back']);
const ARROW_KEYS = new Set(['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight']);
const isSamsung = () => /Tizen/i.test(globalThis.navigator?.userAgent ?? '');

function callShowKeyboard() {
  const fn = globalThis.CouchAndroid?.showKeyboard;
  if (typeof fn !== 'function') return;
  try { fn.call(globalThis.CouchAndroid); } catch { /* ignore */ }
}

function showEnd(input) {
  try {
    const end = input.value.length;
    if (typeof input.setSelectionRange === 'function') input.setSelectionRange(end, end);
  } catch { /* ignore */ }
  input.scrollLeft = input.scrollWidth;
}

export function createTvField({
  className = '',
  inputClassName = '',
  attrs = {},
  boxAttrs = {},
  children = [],
  onOpen = null,
  onText = null,
  onWord = null, // a word is finished: from now on its text may be changed
  onDone = null,
  onClosed = null,
} = {}) {
  const input = el('input', {
    type: 'text',
    tabindex: '-1',
    class: inputClassName ? `tv-field-input ${inputClassName}` : 'tv-field-input',
    ...attrs,
  });
  const box = el('div', {
    role: 'button',
    tabindex: '-1',
    class: className ? `tv-field ${className}` : 'tv-field',
    ...boxAttrs,
  }, ...children, input);

  let isOpen = false;
  let alive = true;
  let isThere = false; // our app told that the keyboard is on the screen
  let isSeen = false; // it is there while this field is open; then the app also tells when it goes
  let hasCome = false; // the app told so after this field asked for it, not of a moment before
  let isCovered = false; // something of the app itself lay over the page when the field opened
  let isComposing = false; // the keyboard is still busy with a word: its text is not to be touched now
  let openText = '';
  let openedAt = 0;
  let closedAt = 0;
  let lastActivityAt = 0;
  let lostTimer = null;
  let goneTimer = null;
  let wasLost = false; // it lost its letters while it was opening, and nobody did that

  function askForKeyboard() {
    input.focus({ preventScroll: true });
    showEnd(input);
    callShowKeyboard();
  }

  function open() {
    if (!alive) return;
    onOpen?.();
    clearTimeout(goneTimer);
    const already = isOpen;
    isOpen = true;
    isSeen = isThere && Date.now() - closedAt < LEAVING_MS; // opened again before Android had taken it away
    hasCome = false;
    isCovered = typeof document.hasFocus === 'function' && !document.hasFocus();
    openText = input.value;
    openedAt = Date.now();
    lastActivityAt = openedAt;
    box.classList.add('is-open');
    if (already && document.activeElement === input) input.blur();
    wasLost = false;
    askForKeyboard();
  }

  function finish(kind) {
    if (!isOpen) return;
    isOpen = false;
    clearTimeout(goneTimer);
    closedAt = Date.now();
    box.classList.remove('is-open');
    if (document.activeElement === input) input.blur();
    box.focus({ preventScroll: true });
    if (kind === 'done') onDone?.();
    else onClosed?.();
  }

  function handleEnter() {
    if (!isOpen) return;
    if (!isSeen && input.value === openText && (Date.now() - lastActivityAt) >= REOPEN_IDLE_MS) {
      open();
      return;
    }
    finish('done');
  }

  function handleKeyDown(event) {
    if (!isOpen) return false;
    const key = event.key ?? '';
    const code = event.keyCode ?? 0;

    if (code === SAMSUNG_DONE) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) finish('done');
      return true;
    }
    if (code === SAMSUNG_CANCEL || code === SAMSUNG_BACK || BACK_KEYS.has(key)) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) finish('closed');
      return true;
    }
    if (code === 229) return true; // the keyboard keeps this key for itself, to finish a word or to choose one
    if (key === 'Enter' || key === 'Select') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) handleEnter();
      return true;
    }
    // The keyboard has two arrows of its own, to walk through the word. They arrive here like those of the remote.
    if ((key === 'ArrowLeft' || key === 'ArrowRight') && (isSeen || isSamsung())) return true;
    if (ARROW_KEYS.has(key)) {
      finish('closed');
      return false;
    }
    return false;
  }

  function handleAction(action) {
    if (!isOpen) return false;
    if (action === 'back') {
      finish('closed');
      return true;
    }
    if (action === 'enter') {
      handleEnter();
      return true;
    }
    if ((action === 'left' || action === 'right') && (isSeen || isSamsung())) return true;
    if (action === 'up' || action === 'down' || action === 'left' || action === 'right') {
      finish('closed');
      return false;
    }
    return false;
  }

  function close({ refocus = true } = {}) {
    if (!isOpen) return;
    isOpen = false;
    clearTimeout(goneTimer);
    closedAt = Date.now();
    box.classList.remove('is-open');
    if (document.activeElement === input) input.blur();
    if (refocus) box.focus({ preventScroll: true });
  }

  input.addEventListener('input', () => {
    lastActivityAt = Date.now();
    onText?.(input.value);
  });
  input.addEventListener('compositionstart', () => { isComposing = true; });
  input.addEventListener('compositionend', () => { isComposing = false; onWord?.(input.value); });

  // When a question of the app itself has just gone, Android takes the letters off the field once more a moment after the
  // page came back in front. Nobody closed it, so it asks for the keyboard again.
  input.addEventListener('blur', () => {
    if (!isOpen || Date.now() - openedAt > LOST_MS) return;
    wasLost = true;
    clearTimeout(lostTimer);
    lostTimer = setTimeout(() => {
      if (!alive || !isOpen || document.activeElement === input) return;
      if (typeof document.hasFocus === 'function' && !document.hasFocus()) return; // comes back with the page itself
      askForKeyboard();
    }, LOST_WAIT_MS);
  });

  input.addEventListener('keydown', handleKeyDown);

  box.addEventListener('click', (event) => {
    if (!alive) return;
    if (isOpen) {
      if (event?.target === input) return;
      handleEnter();
      return;
    }
    open();
  });

  const offKeyboard = onKeyboard((payload) => {
    if (typeof payload?.open !== 'boolean') return;
    isThere = payload.open;
    if (!alive || !isOpen) return;
    isSeen = isThere;
    clearTimeout(goneTimer);
    if (isThere) hasCome = true;
    else if (wasLost && Date.now() - openedAt < SETTLE_MS) goneTimer = setTimeout(goneForGood, GONE_WAIT_MS);
    else if (hasCome || Date.now() - openedAt >= LEAVING_MS) finish('closed');
  });

  // After such a loss the keyboard comes, goes and comes again within half a second. When it stays away the field asks
  // for it once more, and gives up after that.
  function goneForGood() {
    if (!alive || !isOpen || isThere) return;
    if (!wasLost) { finish('closed'); return; }
    wasLost = false;
    askForKeyboard();
    goneTimer = setTimeout(goneForGood, SETTLE_MS);
  }

  // A question of the app itself lay over the page when this field wanted to open: it opens once that is gone.
  // The browser may have given the field its letters already then, but no keyboard comes for a page that is not in front.
  const onWindowFocus = () => {
    if (alive && isOpen && !isSeen && (isCovered || document.activeElement !== input)) open();
  };
  globalThis.addEventListener?.('focus', onWindowFocus);

  function destroy() {
    alive = false;
    clearTimeout(lostTimer);
    clearTimeout(goneTimer);
    offKeyboard();
    globalThis.removeEventListener?.('focus', onWindowFocus);
    close({ refocus: false });
  }

  return {
    box,
    input,
    get isOpen() { return isOpen; },
    get isComposing() { return isComposing; },
    get value() { return input.value; },
    set value(v) {
      input.value = String(v ?? '');
      input.scrollLeft = input.value ? input.scrollWidth : 0;
      if (isOpen && !input.value) openText = ''; // emptied for a new try: nothing has been typed yet
    },
    open,
    close,
    destroy,
    handleKeyDown,
    handleAction,
  };
}
