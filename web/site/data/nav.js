// The one place that decides what is in the menu, and in which order.
// The section the viewer is in never shows. Its place says Home, so left and then OK always leaves.
// On the main page there is no Home: that is where the viewer already is.
// The words are in lang/, as menu.search and so on.
export const HOUSEHOLD = { liveTv: true };

const ITEMS = {
  me: {}, // drawn as the person's picture and name; opens their own page
  search: {},
  pick: {}, // one title at a time, no lists
  saved: {},
  live: { needs: 'liveTv' },
};
const HOME = { id: 'home' };

const RAIL = ['me', 'search', 'pick', 'saved', 'live']; // TV and desktop, top to bottom
const PHONE = ['search', 'pick', 'saved', 'live', 'me']; // bottom bar, left to right

const list = (ids, section, household) => ids
  .map((id) => (id === section ? HOME : { id, ...ITEMS[id] }))
  .filter((item) => !item.needs || household[item.needs]);

// section: 'home' for the main page, one of the items, or anything else for a page that is in none of them.
export function railItems(section = 'home', household = HOUSEHOLD) {
  const items = list(RAIL, section, household);
  if (section !== 'home' && !items.includes(HOME)) items.splice(1, 0, HOME);
  return items;
}

// A sixth item does not fit on a phone, and pages in no section have a Back button at the top.
export const phoneItems = (section = 'home', household = HOUSEHOLD) => list(PHONE, section, household);
