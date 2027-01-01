// The menu rail, shared by the TV and desktop views. What is in it comes from nav.js.
import { el, icon } from './dom.js';
import { roundFace } from './face.js';
import { tr } from './language.js';
import { ms } from './motion.js';
import { railItems } from './nav.js';
import { source } from './source.js';
import { store } from './store.js';

export function buildRail(app, props = {}) {
  const me = store.me.profile;
  const items = railItems(app.section, source.capabilities);
  const els = items.map(({ id }, i) => {
    const current = id === app.section;
    const word = el('span', { class: 'rail-word' }, id === 'me' ? me.name : tr(`menu.${id}`));
    word.style.setProperty('--wait', `${i * ms('stagger')}ms`);
    return el('button', {
      type: 'button',
      class: `rail-item rail-${id}${current ? ' is-current' : ''}`,
      'aria-current': current ? 'page' : null,
      onclick: () => app.open(id),
      ...props,
    }, id === 'me' ? roundFace(me.animal, me.colour) : icon(id), word);
  });
  // The parts above and below take the same room, so the middle stays in the middle, whatever is in them.
  const part = (place) => els.filter((_, i) => (items[i].place ?? 'middle') === place);
  const node = el('nav', { class: 'rail', 'aria-label': tr('menu.label') }, el('div', { class: 'rail-back' }),
    el('div', { class: 'rail-top' }, part('top')), el('div', { class: 'rail-middle' }, part('middle')), el('div', { class: 'rail-foot' }, part('bottom')));
  return { node, els, ids: items.map((i) => i.id) };
}
