// Shared by every view: the credits TMDB, IMDb and IntroDB ask for, and (in ?demo=1) the preview bar.
import { androidAbout } from './bridge.js';
import { button, el, ourName } from './dom.js';
import { tr } from './language.js';
import { assetUrl } from './source.js';

// Who made Couch, and where it lives. Plain words, no link: a TV has nothing to open it with, and the Android app opens nothing outside Couch.
export const MADE = { name: 'Mees Kroes', where: 'github.com/mees-kroes/couch' };

export function about(app) {
  const back = app.view === 'tv' && button(tr('back'), 'back', { onclick: () => app.back() });
  const showBar = app.isDemo && !app.chrome && button(tr('about.bar'), null, { onclick: () => app.setChrome(true) });
  const buttons = [back, showBar].filter(Boolean);
  const shellInfo = androidAbout();
  const updateReady = Boolean(shellInfo?.updateWaiting && shellInfo?.updatesAllowed);
  const node = el('section', { class: 'about' },
    ourName(),
    el('h1', {}, tr('about.title')),
    el('p', { class: 'about-made' }, tr('about.made', { ...MADE, where: `\n${MADE.where}` })),
    el('img', { class: 'about-logo', src: assetUrl('assets/tmdb.svg'), alt: 'The Movie Database (TMDB)' }),
    // These three are the exact words that TMDB, IMDb and IntroDB ask for, so they are the same in every language.
    el('p', { lang: 'en' }, 'This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB.'),
    el('p', { class: 'about-more' }, tr(app.isDemo ? 'about.sources' : 'about.appSources')),
    el('p', { class: 'about-more', lang: 'en' }, 'Information courtesy of IMDb (https://www.imdb.com). Used with permission.'),
    el('p', { class: 'about-more', lang: 'en' }, 'Contains information from IntroDB (https://introdb.app), which is made available under the Open Database License (ODbL).'),
    updateReady && el('p', { class: 'about-more about-update' }, tr('about.updateReady')),
    buttons.length > 0 && el('div', { class: 'about-buttons' }, buttons));
  return { node, buttons, lines: buttons.length ? [buttons] : [] };
}
