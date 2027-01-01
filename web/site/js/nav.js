// The one place that decides what is in the menu, and in which order.
// The menu stands still: every button always stays in the same place, and the current page is lit up.
// The words are in lang/, as menu.home, menu.search and so on.

const ITEMS = {
  home: {},
  search: {},
  pick: {}, // one title at a time, no lists
  saved: {},
  live: { needs: 'liveTv' },
  history: { needs: 'history', place: 'bottom' },
  me: { place: 'top' }, // drawn as the person's picture and name; opens their own page
};

// TV and desktop, top to bottom: the face at the top, History at the foot, the rest in the middle of the screen.
const RAIL = ['me', 'home', 'search', 'pick', 'saved', 'live', 'history'];
const PHONE = ['home', 'search', 'saved', 'live', 'me']; // bottom bar, left to right

const capsOf = (section, capabilities) => (section && typeof section === 'object' ? section : capabilities) ?? { liveTv: false };
const list = (ids, capabilities) => ids
  .map((id) => ({ id, ...ITEMS[id] }))
  .filter((item) => !item.needs || (item.needs === 'history' ? capabilities?.history !== false : Boolean(capabilities?.[item.needs])));

export function railItems(section = 'home', capabilities = { liveTv: false }) {
  return list(RAIL, capsOf(section, capabilities));
}

export function phoneItems(section = 'home', capabilities = { liveTv: false }) {
  return list(PHONE, capsOf(section, capabilities));
}
