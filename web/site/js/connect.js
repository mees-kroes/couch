// The first screen of a device that belongs to no household yet. It asks for the code of one.
import { troubleButton } from './diary.js';
import { el, ourName } from './dom.js';
import { tr } from './language.js';
import { store } from './store.js';
import { createTvField } from './tv-field.js';

export const CODE_LENGTH = 8;

// What somebody typed or pasted, as a code: any case, and without spaces or dashes.
export const asCode = (text) => text.replace(/[\s\u2010-\u2015-]/g, '').toUpperCase();
// Without 0 O 1 I L, which look like one another.
const cleanCode = (text) => asCode(text).replace(/[^2-9A-HJKMNP-Z]/g, '').slice(0, CODE_LENGTH);
const isWhole = (code) => code.length === CODE_LENGTH && /^[2-9A-HJKMNP-Z]+$/.test(code);

const message = () => el('p', { class: 'connect-note', role: 'alert' });

// Plain-words wait message for HTTP 429 Retry-After.
export function waitMessage(seconds) {
  const s = Math.max(1, Math.ceil(seconds));
  if (s >= 60) return tr('connect.waitMinutes', { n: Math.ceil(s / 60) });
  return tr('connect.waitSeconds', { n: s });
}

function makeCooldown(note) {
  let until = 0;
  let timer = null;
  const stop = () => { clearTimeout(timer); timer = null; };
  const remaining = () => Math.max(0, Math.ceil((until - Date.now()) / 1000));
  const paint = () => {
    const msLeft = until - Date.now();
    if (msLeft <= 0) {
      until = 0;
      stop();
      note.textContent = '';
      return false;
    }
    note.textContent = waitMessage(Math.ceil(msLeft / 1000));
    return true;
  };
  const tick = () => {
    if (!paint()) return;
    const msLeft = until - Date.now();
    timer = setTimeout(tick, Math.min(1000, msLeft + 5));
  };
  const start = (seconds) => {
    until = Date.now() + Math.max(1, Math.ceil(seconds)) * 1000;
    stop();
    tick();
  };
  return {
    get active() { return remaining() > 0; },
    paint,
    start,
    stop,
  };
}

// Says no without asking anyone when it cannot be a code at all, or while Retry-After is still running.
async function send(app, note, cooldown, setTrouble) {
  if (cooldown.active) { cooldown.paint(); return false; }
  note.textContent = '';
  setTrouble?.(null);
  const code = asCode(store.code);
  if (!isWhole(code)) { note.textContent = tr('connect.wrong'); return false; }
  const result = await app.connect(code);
  if (result === true || result?.ok) { cooldown.stop(); return true; }
  if (result?.error === 'too_many_requests') cooldown.start(result.retryAfter ?? 5);
  else if (result?.error === 'too_many_devices') {
    note.textContent = tr('connect.full');
    setTrouble?.(note.textContent);
  } else if (result?.error === 'wrong_code') {
    note.textContent = tr('connect.wrong');
  } else {
    note.textContent = tr('connect.offline');
    setTrouble?.(note.textContent);
  }
  return false;
}

// TV: eight boxes with a real full-size invisible <input> over them for the OS keyboard. The eighth letter sends it.
export function codeField(app, { onTrouble = null } = {}) {
  const note = message();
  const cooldown = makeCooldown(note);
  const troubleSlot = el('div', { class: 'connect-trouble', hidden: true });
  const setTrouble = (words) => {
    if (!words) {
      troubleSlot.hidden = true;
      troubleSlot.replaceChildren();
      onTrouble?.(null);
      return;
    }
    const btn = troubleButton({ screen: 'connect', words, className: 'btn-text', tabindex: '-1' });
    troubleSlot.replaceChildren(btn);
    troubleSlot.hidden = false;
    onTrouble?.(btn);
  };
  const boxes = Array.from({ length: CODE_LENGTH }, () => el('span', { class: 'connect-box' }));
  let busy = false;
  let stopped = false;

  const paint = () => {
    boxes.forEach((box, i) => {
      box.textContent = store.code[i] ?? '';
      box.classList.toggle('is-next', i === store.code.length);
    });
    field.box.setAttribute('aria-label', store.code ? `${tr('connect.label')} ${store.code}` : tr('connect.label'));
  };

  const submit = async () => {
    if (busy || stopped) return;
    busy = true;
    const ok = await send(app, note, cooldown, setTrouble);
    busy = false;
    if (stopped) return;
    if (ok) {
      field.close({ refocus: false });
      return;
    }
    // Clear the boxes right away while keeping the message and the keyboard open for a new try.
    store.code = '';
    field.value = '';
    paint();
  };

  // The boxes show the code. The text under them is only tidied when the keyboard is not in the middle of a word:
  // changed under its hands, it would type letters twice.
  const tidy = () => { if (!field.isComposing && field.value !== store.code) field.value = store.code; };

  const apply = (raw) => {
    if (busy || stopped) { tidy(); return; }
    const next = cleanCode(raw);
    if (next === store.code) { tidy(); return; }
    store.code = next;
    tidy();
    if (store.code && !cooldown.active) { note.textContent = ''; setTrouble(null); }
    paint();
    if (store.code.length === CODE_LENGTH) submit();
  };

  const field = createTvField({
    className: 'connect-boxes',
    children: boxes,
    boxAttrs: { 'aria-label': tr('connect.label') },
    attrs: {
      'aria-label': tr('connect.label'),
      maxlength: 40,
      autocapitalize: 'characters',
      autocomplete: 'off',
      spellcheck: 'false',
      enterkeyhint: 'done',
    },
    onText: apply,
    onWord: tidy,
  });

  const type = (ch) => {
    if (busy || stopped || store.code.length === CODE_LENGTH) return;
    const cleaned = cleanCode(ch);
    if (!cleaned) return;
    apply(store.code + cleaned);
  };

  const erase = () => {
    if (busy || stopped || !store.code) return;
    store.code = store.code.slice(0, -1);
    field.value = store.code;
    if (!cooldown.active) { note.textContent = ''; setTrouble(null); }
    paint();
  };

  store.code = cleanCode(store.code);
  field.value = store.code;
  paint();

  const node = el('section', { class: 'connect' }, ourName(), el('h1', {}, tr('connect.title')), field.box, note, troubleSlot);
  return {
    node,
    field,
    box: field.box,
    input: field.input,
    open: () => field.open(),
    type,
    erase,
    stop: () => {
      stopped = true;
      cooldown.stop();
      field.destroy();
    },
    fill: (code) => {
      if (busy || stopped) return;
      store.code = '';
      field.value = '';
      if (!cooldown.active) { note.textContent = ''; setTrouble(null); }
      apply(code);
    },
  };
}

// Desktop and phone: one field, connects by itself after the eighth character (typed or pasted).
export function codeForm(app) {
  const note = message();
  const cooldown = makeCooldown(note);
  const troubleSlot = el('div', { class: 'connect-trouble', hidden: true });
  const setTrouble = (words) => {
    if (!words) {
      troubleSlot.hidden = true;
      troubleSlot.replaceChildren();
      return;
    }
    troubleSlot.replaceChildren(troubleButton({ screen: 'connect', words, className: 'btn-text' }));
    troubleSlot.hidden = false;
  };
  let busy = false;
  const input = el('input', { type: 'text', class: 'connect-input', 'aria-label': tr('connect.label'), maxlength: 40, autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', enterkeyhint: 'go' });
  input.value = store.code;

  const setBusy = (on) => {
    busy = on;
    input.readOnly = on;
    input.classList.toggle('is-busy', on);
    if (on) input.setAttribute('aria-busy', 'true');
    else input.removeAttribute('aria-busy');
  };

  const check = async () => {
    if (busy) return;
    setBusy(true);
    const ok = await send(app, note, cooldown, setTrouble);
    setBusy(false);
    if (!ok) {
      store.code = '';
      input.value = '';
      input.focus();
    }
  };

  input.addEventListener('input', () => {
    if (busy) { input.value = store.code; return; }
    store.code = input.value;
    if (input.value && !cooldown.active) { note.textContent = ''; setTrouble(null); }
    if (asCode(input.value).length >= CODE_LENGTH) check();
  });

  const submit = (event) => {
    event.preventDefault();
    check();
  };

  const node = el('form', { class: 'connect', onsubmit: submit }, ourName(), el('h1', {}, tr('connect.title')),
    el('div', { class: 'connect-field' }, input), note, troubleSlot);
  return {
    node,
    input,
    stop: () => cooldown.stop(),
    fill: (code) => {
      if (busy) return;
      store.code = input.value = code;
      if (!cooldown.active) note.textContent = '';
      check();
    },
  };
}
