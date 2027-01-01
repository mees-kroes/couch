// The page of the person who is watching: who they are, someone else instead, and what they set for themselves.
import { closeAsk, openAsk } from './ask.js';
import { troubleButton } from './diary.js';
import { button, el, icon } from './dom.js';
import { Life, roundFace } from './face.js';
import { tr } from './language.js';
import { MAX_LANGUAGES, OPTIONS, tongueName } from './options.js';
import { source } from './source.js';
import { store } from './store.js';
import { updateLine } from './update.js';

const DRAG_PX = 6; // less is a click

// OK on a line opens its choices.
function choose(app, { id, values, name }, from) {
  const now = store.me.options[id];
  openAsk(app.ui, {
    heading: tr(`set.${id}`),
    kind: 'is-list',
    from,
    buttons: values().map((value) => ({ label: name(value), icon: value === now ? 'check' : null, on: value === now, act: () => app.set(id, value) })),
  });
}

// Languages in order ----------------------------------------------------------

const moved = (list, from, to) => {
  const next = [...list];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
};

// at: the line that gets the focus.
function openList(app, option, { at = 0, from } = {}) {
  const { options } = store.me;
  const list = option.list(options);
  const save = (next, to) => { app.set(option.id, next); openList(app, option, { at: to }); };
  const canAdd = list.length < MAX_LANGUAGES && option.values().length > list.length;
  openAsk(app.ui, {
    heading: tr(`set.${option.id}`),
    note: tr('list.note'),
    kind: 'is-list',
    from,
    at,
    buttons: [
      ...list.map((code, i) => ({ label: `${i + 1}. ${tongueName(code)}`, act: () => openLine(app, option, i, save) })),
      canAdd && { label: tr('list.add'), icon: 'plus', act: () => openAdd(app, option, save) },
      !option.least && { label: tr(options.subtitlesOn ? 'list.off' : 'list.on'), act: () => { app.set('subtitlesOn', !options.subtitlesOn); openList(app, option, { at: list.length + Number(canAdd) }); } },
    ].filter(Boolean),
  });
  if (app.view === 'desktop') draggable(app.ui.ask.nodes.slice(0, list.length), (a, b) => { closeAsk(app.ui); save(moved(list, a, b), b); });
}

// One language of the list: earlier, later or away with it.
function openLine(app, option, i, save) {
  const list = option.list(store.me.options);
  const canGo = list.length > option.least;
  const up = () => openList(app, option, { at: i });
  openAsk(app.ui, {
    heading: tongueName(list[i]),
    note: canGo ? null : tr('list.last'),
    kind: 'is-list',
    up,
    buttons: [
      i > 0 && { label: tr('list.up'), act: () => save(moved(list, i, i - 1), i - 1) },
      i < list.length - 1 && { label: tr('list.down'), act: () => save(moved(list, i, i + 1), i + 1) },
      canGo ? { label: tr('list.remove'), act: () => save(list.filter((l) => l !== list[i]), Math.max(0, i - 1)) } : { label: tr('back'), act: up },
    ].filter(Boolean),
  });
}

function openAdd(app, option, save) {
  const list = option.list(store.me.options);
  openAsk(app.ui, {
    heading: tr('list.add'),
    kind: 'is-list',
    up: () => openList(app, option, { at: list.length }),
    buttons: option.values().filter((code) => !list.includes(code)).map((code) => ({ label: tongueName(code), act: () => save([...list, code], list.length) })),
  });
}

// With a mouse a line can be dragged to another place. drop(from, to) comes after the click that ends it.
// Capturing click guard lives on the parent (not the item) so Chromium < 89 blocks the item's click handler too.
function draggable(nodes, drop) {
  const parent = nodes[0]?.parentNode;
  let dragged = false;
  parent?.addEventListener('click', (event) => {
    if (!dragged) return;
    event.stopPropagation();
    event.preventDefault();
  }, true);
  nodes.forEach((node, from) => {
    let down = null;
    let to = from;
    const place = (y) => nodes.forEach((other, i) => {
      const step = i === from ? y : i > from && i <= to ? -node.offsetHeight : i < from && i >= to ? node.offsetHeight : 0;
      other.style.transform = step ? `translateY(${step}px)` : '';
    });
    const end = () => {
      if (!down) return;
      const wasMoved = down.moved;
      down = null;
      node.classList.remove('is-dragged');
      if (!wasMoved) return;
      dragged = true;
      setTimeout(() => { dragged = false; if (to === from) place(0); else drop(from, to); }, 0);
    };
    node.addEventListener('pointerdown', (event) => {
      if (event.button || event.pointerType === 'touch') return;
      down = { y: event.clientY, moved: false };
      node.setPointerCapture?.(event.pointerId);
    });
    node.addEventListener('pointermove', (event) => {
      if (!down) return;
      const y = event.clientY - down.y;
      if (!down.moved && Math.abs(y) < DRAG_PX) return;
      down.moved = true;
      node.classList.add('is-dragged');
      to = Math.max(0, Math.min(nodes.length - 1, from + Math.round(y / node.offsetHeight)));
      place(y);
    });
    node.addEventListener('pointerup', end);
    node.addEventListener('pointercancel', () => { if (!down) return; to = from; end(); });
  });
}

// Asks once, with Back chosen: nobody gets back in without the code of the household.
const logoutButton = (app) => button(tr('me.logout'), null, {
  class: 'btn-text me-logout',
  onclick: (event) => openAsk(app.ui, {
    heading: tr('me.logoutAsk'),
    note: tr('me.logoutNote'),
    kind: app.view === 'phone' ? 'is-list' : 'is-row',
    from: event.currentTarget,
    at: 1,
    buttons: [
      { label: tr('me.logout'), act: () => app.disconnectDevice() },
      { label: tr('back') },
    ],
  }),
});

// lines: the buttons from top to bottom. life: keeps their face alive.
export function mePage(app) {
  const { profile, options } = store.me;
  const other = store.people.length > 1 && button(tr('me.switch'), null, { class: 'me-switch', onclick: () => app.switchPerson() });
  const open = (option, from) => (option.isList ? openList(app, option, { from }) : choose(app, option, from));
  const hasUse = (o) => !o.isHidden && (o.id !== 'trailers' || source.capabilities.trailers !== false);
  const settings = OPTIONS.filter(hasUse).map((option) => el('button', { type: 'button', class: 'setting', onclick: (event) => open(option, event.target.closest('.setting')) },
    el('span', { class: 'setting-name' }, tr(`set.${option.id}`)), el('span', { class: 'setting-value' }, option.say(options))));
  settings.push(updateLine());
  const historyBtn = app.view === 'phone' && source.can('history')
    ? el('button', { type: 'button', class: 'me-line me-history', onclick: () => app.go({ name: 'history' }) },
      el('span', { class: 'setting-name' }, tr('menu.history')), icon('next'))
    : null;
  const low = [
    button(tr('about.title'), null, { class: 'btn-text', onclick: () => app.go({ name: 'about' }) }),
    troubleButton({ screen: 'settings', className: 'btn-text' }),
    logoutButton(app),
    app.isDemo && !app.chrome && button(tr('about.bar'), null, { class: 'btn-text', onclick: () => app.setChrome(true) }),
  ].filter(Boolean);
  const face = roundFace(profile.animal, profile.colour);
  const faceBtn = el('button', { type: 'button', class: 'me-face', 'aria-label': tr('face.change'), onclick: () => app.go({ name: 'face' }) }, face);
  const life = new Life({ looks: true, rest: 0.55 }); // large and alive: it says hello and never just stares
  life.wake(face);
  const node = el('section', { class: 'me' },
    el('header', { class: 'me-top' }, faceBtn, el('div', { class: 'me-who' }, el('h1', {}, profile.name), other && el('div', { class: 'settings-line' }, other))),
    historyBtn && el('div', { class: 'settings-line' }, historyBtn),
    settings.map((line) => el('div', { class: 'settings-line' }, line)),
    el('div', { class: 'settings-line me-low' }, low));
  const topLine = other ? [faceBtn, other] : [faceBtn];
  return { node, lines: [topLine, ...(historyBtn ? [[historyBtn]] : []), ...settings.map((line) => [line]), low], startCol: other ? 1 : 0, life };
}
