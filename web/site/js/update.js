// The line on someone's own page that says which version this is, and looks for a newer one when it is pressed.
import { appVersion, lookForApp } from './bridge.js';
import { el } from './dom.js';
import { fresh } from './fresh.js';
import { tr } from './language.js';
import { RELEASE } from './version.js';

const SEEN_MS = 800; // an answer that comes sooner looks as if nothing happened
const seen = () => new Promise((resolve) => { setTimeout(resolve, SEEN_MS); });

// The app around the page has a number of its own: page 12 inside app 0.4 is 0.4.12. A browser takes that of the newest app.
const NEWEST_APP = '0.7';
export const versionName = () => `${appVersion() ?? NEWEST_APP}.${RELEASE}`;

const say = {
  looking: () => tr('update.looking'),
  coming: () => tr('update.coming'),
  newest: () => tr('update.newest', { n: versionName() }),
  ready: () => tr('about.updateReady'), // Android asks the rest
  failed: () => tr('connect.offline'),
};

export function updateLine() {
  const value = el('span', { class: 'setting-value', role: 'status' }, tr('update.version', { n: versionName() }));
  const tell = (state) => { value.textContent = say[state](); };
  let isLooking = false;
  const look = async () => {
    if (isLooking) return;
    isLooking = true;
    tell('looking');
    const [app] = await Promise.all([lookForApp(tell), seen()]);
    if (app === 'ready') tell(app); // a new app opens with the newest page by itself
    else {
      const page = await fresh.look();
      tell(page === 'newest' && app === 'failed' ? app : page);
      if (page === 'coming') {
        await seen();
        fresh.go({ now: value.isConnected }); // somebody who went on with something else is not disturbed
      }
    }
    isLooking = false;
  };
  return el('button', { type: 'button', class: 'setting', onclick: look }, el('span', { class: 'setting-name' }, tr('update.look')), value);
}
