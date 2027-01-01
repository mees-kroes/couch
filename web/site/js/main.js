// Starts Couch: connects to the service at the same address as the page, or runs the local sample when ?demo=1.
import './door.js';
import { exitShell, onShellKey, resetBridge } from './bridge.js';
import { bindContext } from './context.js';
import { DesktopView } from './desktop.js';
import { diary } from './diary.js';
import { clearLogoToneCache, el, fitWords } from './dom.js';
import { earlySearcher } from './early.js';
import { freeze, isAnimal, isColour, roundFace } from './face.js';
import { Finder } from './finder.js';
import { fresh } from './fresh.js';
import { keep } from './keep.js';
import { clearLastLanguage, deviceLanguage, isLanguage, isLoaded, lastLanguage, loadLanguage, rememberLanguage, speak, spoken, tr } from './language.js';
import { nextEpisode, playKey, playRoute, profile, title } from './library.js';
import { forgetLines, forgetMine } from './live-data.js';
import { FIRST_WAIT, WAITS } from './loading.js';
import { LEVELS, applyMotion, bindPress, chosenLevel, isTizen4, level, setLevel, tap } from './motion.js';
import { PhoneView } from './phone.js';
import { check, parse } from './routes.js';
import { HOME, isRecent, makeSession, stackFor } from './session.js';
import { shownTracker } from './shown.js';
import { assetUrl, baseUrl, resetServiceSource, setApiCallObserver, source } from './source.js';
import { store } from './store.js';
import { STRETCHED } from './stretched.js';
import { watchTrailer } from './trailer.js';
import { TvView } from './tv.js';
import { clearWatchedUndo } from './watched.js';
import { clearSeenWhy } from './why.js';

const VIEWS = { tv: TvView, desktop: DesktopView, phone: PhoneView };
const BY_THEMSELVES = { tv: true, desktop: false, phone: false };
const DEVICE_NAMES = { tv: 'TV', desktop: 'Desktop', phone: 'Phone' };
const KEYS = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right', Enter: 'enter', Select: 'enter', Escape: 'back', Backspace: 'back', GoBack: 'back', BrowserBack: 'back', XF86Back: 'back' };
const SAMSUNG_BACK_CODE = 10009;
// The channel keys of a remote: by name on Android TV and in a browser, by number on a Samsung.
const CHANNEL_KEYS = { ChannelUp: 'channelUp', ChannelDown: 'channelDown' };
const SAMSUNG_CHANNEL_KEYS = { 427: 'channelUp', 428: 'channelDown', 10073: 'channelList' };
const PLAYER_KEYS = { ' ': 'space', f: 'full', m: 'mute', c: 'subtitles' };
const DEMO_SESSION_KEY = 'couch-preview-session';
const DEMO_SETTINGS_KEY = 'couch-preview-settings';
const DEMO_HOUSEHOLD_KEY = 'couch-preview-household';
const REAL_SESSION_KEY = 'couch-session';
const TV = { width: 1920, height: 1080 };
const PHONE = { width: 390, height: 844 };
const REPEAT_MS = 85;
const HOLD_MS = 500;
const LEAVE_MS = 700;
const WORDS_WAIT_MS = 600; // PROVISIONAL. How long the first screen waits for its own language, so that nobody sees it in English first.
const FOCUS_SEARCH_MS = 5000; // PROVISIONAL. How long a trailer plays before its title is worth a search.
const FIND_SECONDS = [0, 5, 20];

const bootAt = Date.now();
const query = new URLSearchParams(location.search);
const isDemo = query.get('demo') === '1';
const frame = document.querySelector('#frame');
const screen = document.querySelector('#screen');

// Begin loading the last used (or requested) language JSON as early as possible, in parallel with the first service request.
const earlyLangHint = isLanguage(query.get('lang')) ? query.get('lang') : (lastLanguage() || deviceLanguage());
const earlyLangJob = earlyLangHint && earlyLangHint !== 'en' && !isLoaded(earlyLangHint) ? loadLanguage(earlyLangHint) : null;

resetBridge();
earlySearcher.reset();
shownTracker.reset();
clearWatchedUndo();
fresh.reset();
keep.reset();
diary.reset();
setApiCallObserver(null);

// Packaged apps (Tizen/Android) set window.COUCH_BASE so fonts load from the server too.
if (baseUrl() && typeof FontFace !== 'undefined' && document.fonts?.add) {
  const fontFiles = [
    ['assets/fonts/figtree-latin-ext.woff2', 'U+0100-02FF, U+1E00-1EFF, U+20A0-20CF'],
    ['assets/fonts/figtree-latin.woff2', 'U+0000-00FF, U+2000-206F, U+2122, U+2212'],
  ];
  for (const [file, unicodeRange] of fontFiles) {
    const src = `url(${assetUrl(file)}) format("woff2")`;
    try {
      const face = new FontFace('Figtree', src, { weight: '400 700', display: 'swap', unicodeRange });
      document.fonts.add(face);
      face.load().catch(() => {});
    } catch {
      // Chromium 56 rejects weight range syntax; register discrete weights instead.
      for (const weight of ['400', '600', '700']) {
        try {
          const face = new FontFace('Figtree', src, { weight, display: 'swap', unicodeRange });
          document.fonts.add(face);
          face.load().catch(() => {});
        } catch { /* ignore */ }
      }
    }
  }
}

// Only load the sample source and preview bar when ?demo=1 is requested.
let demo = null;
let deck = null;
if (isDemo) {
  demo = await import('./demo.js');
  demo.enableDemo({ trailers: query.get('trailers') === 'on' });
  deck = demo.mountDeck();
} else {
  resetServiceSource();
  store.clearProfiles();
  document.querySelector('#deck')?.remove();
}

const SESSION_KEY = isDemo ? DEMO_SESSION_KEY : REAL_SESSION_KEY;
const realPhone = matchMedia('(pointer: coarse)').matches && Math.min(innerWidth, innerHeight) < 600;
const isTvUa = /Tizen|SMART-TV|SmartTV|Web0S|BRAVIA|AFT|Android TV|CrKey|AppleTV|\bTV\b/i.test(navigator.userAgent ?? '');
const defaultView = isDemo ? (realPhone ? 'phone' : 'tv') : (realPhone ? 'phone' : isTvUa ? 'tv' : 'desktop');

// In ?demo=1 the preview bar decides how long a pretend search takes and whether it finds anything.
const find = {
  seconds: FIND_SECONDS.includes(Number(query.get('find') || NaN)) ? Number(query.get('find')) : 20,
  nothing: query.get('nothing') === '1',
};

store.mixed = isDemo && query.get('art') === 'mixed';

const keepFor = (key, value) => { try { localStorage.setItem(key, value); } catch { /* private mode: it lasts until reload */ } };
const withHomeBase = (stack) => (stack[0]?.route?.name === 'home' ? stack : [{ ...HOME }, ...stack.slice(1)]);

let awayEl = null;
function paintAway(away) {
  if (!away || keep.isOfflineShown() || app.ui?.player?.isKept) { // a film on the phone needs nobody: no line over it in every tunnel
    awayEl?.remove();
    awayEl = null;
    return;
  }
  if (!awayEl) awayEl = el('p', { class: 'away-bar', role: 'status' });
  awayEl.textContent = tr('status.away');
  if (!awayEl.isConnected) screen.append(awayEl);
}

const app = {
  isDemo,
  view: VIEWS[query.get('view')] ? query.get('view') : defaultView,
  chrome: isDemo ? (query.has('chrome') ? query.get('chrome') !== '0' : !realPhone) : false,
  stack: [HOME],
  session: null,
  isOpening: true, // "Who's watching" or the household code is up, and no page of anyone
  isConnecting: false,
  inLanguage: null, // a language that the address asks for, until somebody chooses one
  ui: null,
  wait: WAITS.includes(Number(query.get('wait'))) ? Number(query.get('wait')) : FIRST_WAIT, // which loading screen
  lookedFor: new Set(),
  finder: new Finder({ ms: () => find.seconds * 1000, finds: () => !find.nothing }),

  // Whether a trailer may start without being asked for, for this person on this kind of screen. No YouTube trailer on Tizen 4.
  get trailersPlay() { return !isTizen4() && BY_THEMSELVES[this.view] && store.me.options.trailers; },

  // Changes one setting of the person who is watching. The page shows it at once, whatever language that is.
  set(id, value) {
    this.keepOption(id, value);
    if (id === 'language') {
      this.inLanguage = null;
      this.speakTo(store.profileId);
      layout();
    }
    if (!this.isDemo && store.profileId) {
      const profileId = store.profileId;
      source.saveSettings(profileId, store.me.options, store.me.profile.face).then((res) => {
        if (res.ok && id === 'language') source.invalidateProfile(profileId);
      });
    }
    this.keep();
    this.draw();
  },

  // Keeps a profile picture choice (animal + background colour) at once and sends it to the service.
  setFace({ animal, colour }) {
    if (!isAnimal(animal)) return;
    const safeColour = isColour(colour) ? colour : 'own';
    const face = { animal, colour: safeColour };
    const { profile } = store.me;
    profile.face = face;
    profile.animal = animal;
    profile.colour = safeColour;
    profile.avatar = assetUrl(`assets/avatars/${animal}.svg`);
    // Update visible rail/tab avatar at once without tearing down the editor.
    for (const slot of screen.querySelectorAll('.rail-me, .tab-me')) {
      const old = slot.querySelector('.avatar');
      if (old) {
        const next = roundFace(animal, safeColour);
        if (old.parentNode?.replaceChild) old.parentNode.replaceChild(next, old);
        else old.replaceWith(next);
      }
    }
    if (!this.isDemo && store.profileId) {
      source.saveSettings(store.profileId, store.me.options, face);
    }
    this.keep();
  },

  // The same without drawing anything, for what is chosen in the player.
  keepOption(id, value) {
    store.me.options[id] = value;
    if (this.isDemo) keepFor(DEMO_SETTINGS_KEY, JSON.stringify(store.settings));
  },

  // The words follow whoever is watching. If that language JSON is not loaded yet, fetch it and redraw once it arrives.
  wantedLanguage(id) {
    return this.inLanguage ?? store.person(id)?.options.language ?? lastLanguage() ?? deviceLanguage();
  },

  speakTo(id) {
    const code = this.wantedLanguage(id);
    this.langWanted = code;
    if (!this.isConnecting && id && isLanguage(code)) rememberLanguage(code);
    if (isLoaded(code)) {
      speak(code);
    } else {
      speak('en');
      loadLanguage(code).then((ok) => {
        if (ok && this.langWanted === code) this.onLanguageLoaded(code);
      });
    }
    screen.setAttribute('lang', spoken());
    if (awayEl) awayEl.textContent = tr('status.away');
  },

  onLanguageLoaded(code) {
    if (this.langWanted !== code || !this.ui || spoken() === code) return;
    speak(code);
    screen.setAttribute('lang', spoken());
    if (awayEl) awayEl.textContent = tr('status.away');
    if (this.isConnecting || this.isOpening) {
      this.showOpening();
      return;
    }
    if (this.here?.route?.name === 'play' || this.ui?.cancelDownload) return;
    this.keep();
    this.draw();
  },

  // The part of the menu that this screen belongs to: lit up in the fixed menu.
  get section() {
    const name = this.here?.route?.name;
    if (['home', 'search', 'pick', 'saved', 'live', 'history'].includes(name)) return name;
    if (name === 'settings' || name === 'face' || name === 'about') return 'me';
    return null;
  },

  // Takes a title out of Continue watching, on whatever screen this is.
  // Changes the page at once and rolls back if the service refuses.
  async unwatch(id) {
    if (!source.can('unwatch')) return;
    const profileId = store.profileId;
    const prev = store.progress(id);
    store.removeProgress(id);
    if (!this.isDemo && profileId) source.optimisticUnwatch(profileId, id);
    this.keep();
    this.draw();
    if (!this.isDemo && profileId) {
      const res = await source.unwatch(profileId, id);
      if (!res.ok) {
        if (prev && store.profileId === profileId) store.setProgress(id, prev);
        source.rollbackUnwatch(profileId, id);
        if (store.profileId === profileId && !this.isOpening) this.draw();
      }
    }
  },

  // Saves or removes a Live TV channel in Your channels. Changes at once and rolls back if the service refuses.
  async toggleChannel(id) {
    if (!source.can('liveTv')) return;
    const profileId = store.profileId;
    const next = store.toggleChannelSaved(id);
    if (!this.isDemo && profileId) source.optimisticSaveChannel(profileId, id, next);
    if (!this.isDemo && profileId && source.can('lists')) {
      // The service makes "Your channels", so the page asks once it knows, and nothing on the screen moves.
      const res = await source.saveChannel(profileId, id, next);
      if (!res.ok) {
        if (store.profileId === profileId && store.isChannelSaved(id) === next) store.toggleChannelSaved(id);
        source.rollbackSaveChannel(profileId, id);
      }
      forgetMine(profileId);
      if (store.profileId === profileId) this.ui?.liveView?.renewVisible();
      return;
    }
    forgetMine();
    this.keep();
    this.draw();
    if (!this.isDemo && profileId) {
      const res = await source.saveChannel(profileId, id, next);
      if (!res.ok) {
        if (store.profileId === profileId && store.isChannelSaved(id) === next) store.toggleChannelSaved(id);
        source.rollbackSaveChannel(profileId, id);
        forgetMine(profileId);
        if (store.profileId === profileId && !this.isOpening) this.draw();
      }
    }
  },

  // When a remembered page references stale pictures after a service update, refresh quietly with no error.
  async refreshStale() {
    if (this.isDemo || this.isConnecting) return;
    const res = await source.profiles();
    if (this.isConnecting || !res.ok) return;
    if (res.imagesChanged) forgetLines();
    store.setProfiles(res.data);
    if (this.isOpening) {
      this.showOpening();
      return;
    }
    const name = this.here?.route?.name;
    if (name && name !== 'play' && name !== 'face' && name !== 'settings') {
      if (store.profileId) source.invalidateProfile(store.profileId);
      if (res.imagesChanged && name === 'live' && !this.ui?.ask) {
        this.keep();
        this.draw({ quiet: true });
      } else {
        this.ui?.refreshQuiet?.();
      }
    }
  },

  get here() { return this.stack[this.stack.length - 1]; },

  // Remember where focus is before anything changes.
  keep() {
    if (this.isOpening || !this.ui || !store.profileId) return;
    this.here.snap = { view: this.view, ...this.ui.snapshot() };
    const prevTitle = this.session?.profileId === store.profileId ? this.session.titleId : null;
    this.session = makeSession(store.profileId, this.stack, this.here.snap.title ?? prevTitle, Date.now());
    keepFor(SESSION_KEY, JSON.stringify(this.session));
  },

  // A focus position from another view does not fit this one.
  snapOf(layer) { return layer.snap?.view === this.view ? layer.snap : null; },

  draw({ quiet = false } = {}) {
    ok.cancel();
    this.isOpening = false;
    keep.beforeDraw(this);
    this.speakTo(store.profileId);
    this.lookAhead();
    const { route } = this.here;
    const screenName = route.name === 'play' && route.channel ? 'live-play' : route.name;
    const safeId = route.name === 'title' ? route.id : route.name === 'live' && route.country ? route.country : null;
    diary.setScreen(screenName);
    if (route.name !== 'play' && !quiet) diary.step('open', screenName, safeId);
    const openAt = Date.now();
    this.ui.show(route, this.snapOf(this.here), { quiet });
    const openMs = Date.now() - openAt;
    if (openMs > 1000) diary.slow('screen', openMs);
    paintAway(source.isAway());
    this.keep();
  },

  go(route) {
    this.keep();
    this.stack = [...this.stack, { route, snap: null }];
    this.draw();
    guardBack();
  },

  // Starts looking for a version before anyone asks.
  lookAhead() {
    if (!source.can('play') || keep.isOffline()) return;
    const { route } = this.here;
    if (!this.isDemo) {
      if (route.name === 'title') {
        const t = title(route.id);
        const target = t ? playRoute(t, store.progress(route.id)) : null;
        if (target && !keep.playable(target)) earlySearcher.scheduleTitle(store.profileId, target);
        else earlySearcher.cancelTitle();
        return;
      }
      earlySearcher.cancelTitle();
      if (route.name === 'play') earlySearcher.pauseForPlay();
      return;
    }
    const { finder } = this;
    if (route.name === 'title') {
      const t = title(route.id);
      if (t) finder.start(playKey(playRoute(t, store.progress(route.id))), 'page');
      return;
    }
    finder.drop('page', 'next', 'play');
    if (route.name !== 'play' || route.channel) return;
    finder.mark(playKey(route));
    const next = nextEpisode(route);
    if (next) finder.start(playKey(next), 'next');
  },

  // After Home is there, early-search the first Continue watching title, then the next two, one at a time.
  onHomeReady(profileId, data) {
    if (this.isDemo || keep.isOffline() || !profileId || !data?.rows?.length) return;
    const cont = data.rows.find((r) => r.watching);
    if (!cont?.items?.length) return;
    const routes = cont.items.slice(0, 3).map((t) => playRoute(t, store.progress(t.id))).filter((r) => !keep.playable(r));
    if (routes.length) earlySearcher.queueHome(profileId, routes);
  },

  // On a title page, look that title up right away.
  onTitleReady(profileId, t) {
    if (this.isDemo || keep.isOffline() || !profileId || !t || this.here?.route?.name !== 'title' || this.here?.route?.id !== t.id) return;
    const target = playRoute(t, store.progress(t.id));
    if (!keep.playable(target)) earlySearcher.scheduleTitle(profileId, target);
  },

  watchingKeys: (id) => [...store.person(id)?.progress ?? []].map(([key, p]) => {
    const t = title(key);
    return t ? playKey(playRoute(t, p)) : null;
  }).filter(Boolean),

  // While "Who's watching" is up, the last person's first Continue watching title is the best guess (?demo=1).
  lookAheadOpening() {
    if (!this.isDemo || !source.can('play')) return;
    this.lookedFor = new Set();
    this.finder.only(this.watchingKeys(this.session?.profileId)[0]);
  },

  // Once a profile is chosen, its first few at the same time (?demo=1).
  lookAheadStart() {
    if (!this.isDemo || !source.can('play')) return;
    if (this.lookedFor.has(store.profileId)) return;
    this.lookedFor.add(store.profileId);
    this.finder.startAll(this.watchingKeys(store.profileId));
  },

  // A focused card counts once its trailer has played for a while (?demo=1).
  onTrailer: (t) => {
    if (!app.isDemo || !source.can('play')) return;
    clearTimeout(app.soon);
    if (t) app.soon = setTimeout(() => app.finder.start(playKey(playRoute(t, store.progress(t.id))), 'focus'), FOCUS_SEARCH_MS);
    else app.finder.drop('focus');
  },

  // Menu items. The main page is always underneath, so Back leads there.
  open(name) {
    const root = this.stack[0]?.route?.name === 'home' ? this.stack[0] : { ...HOME };
    if (name === 'home') {
      if (this.stack.length === 1 && this.here?.route?.name === 'home') {
        this.ui?.toTop?.();
        return;
      }
      this.keep();
      this.stack = [root];
      this.draw();
      return;
    }
    if (name === 'me') {
      if (this.here?.route?.name === 'settings') { this.ui?.toTop?.(); return; }
      this.go({ name: 'settings' });
      return;
    }
    if (name === 'live' && !source.can('liveTv')) return;
    if (name === 'history' && !source.can('history')) return;
    if (this.here?.route?.name === name && this.stack.length === 2) {
      this.ui?.toTop?.();
      return;
    }
    this.keep();
    if (name === 'search') { store.query = ''; store.genre = null; }
    this.stack = [root, { route: { name }, snap: null }];
    this.draw();
    guardBack();
  },

  // Another episode takes the place of the one that is playing.
  swap(route) {
    this.keep();
    this.stack = [...this.stack.slice(0, -1), { route, snap: null }];
    this.draw();
  },

  // Peels off one layer: first inside the screen, then the screen itself. At the first page, asks the shell to close.
  back() {
    if (this.isOpening) { exitShell(); return; }
    if (this.ui.peel()) {
      // Leaving the loading screen (?demo=1): a title page goes on looking, anywhere else the search stops.
      if (this.isDemo && source.can('play')) {
        const { route } = this.here;
        if (route.name === 'title') this.finder.relax(); else this.finder.drop('play');
        if (route.name === 'play' && !route.channel) this.finder.mark(playKey(route));
      }
      this.keep();
      return;
    }
    if (this.stack.length === 1) {
      if (this.view === 'tv' && !this.isAlone) this.reopen();
      else exitShell();
      return;
    }
    this.keep();
    this.stack = this.stack.slice(0, -1);
    this.draw();
  },

  // With one person in the household there is nobody to choose.
  get isAlone() { return store.people.length === 1; },

  reopen() {
    this.keep();
    this.showOpening();
  },

  // From someone's own page. That page does not come back with them.
  switchPerson() {
    this.keep();
    this.stack = this.stack.slice(0, -1);
    if (this.session) {
      this.session = makeSession(store.profileId, this.stack, this.session.titleId, this.session.at);
      keepFor(SESSION_KEY, JSON.stringify(this.session));
    }
    this.showOpening();
  },

  // The first screen: the household code, "Who's watching", or straight on for someone who lives alone.
  showOpening() {
    this.isOpening = true;
    if (this.isConnecting) {
      diary.step('open', 'connect');
      this.speakTo(null);
      this.finder.only();
      this.ui.connecting();
      paintAway(false);
      return;
    }
    if (this.isAlone) { this.choose(store.people[0].id); return; }
    diary.step('open', 'opening');
    this.speakTo(this.session?.profileId);
    this.ui.opening();
    paintAway(source.isAway());
    this.lookAheadOpening();
  },

  // Connects this device with an 8-character household code.
  async connect(code) {
    const res = await source.connect(code, { name: DEVICE_NAMES[this.view] });
    if (!res.ok || !this.isConnecting) return res;
    store.code = '';
    keepFor(SESSION_KEY, 'null');
    this.session = null;
    this.isConnecting = false;
    if (this.isDemo) {
      store.household = res.household;
      keepFor(DEMO_HOUSEHOLD_KEY, res.household);
    } else {
      store.household = res.household;
      const [profilesRes] = await Promise.all([source.profiles(), source.languages(), source.health()]);
      if (this.isConnecting) return res; // e.g. 401 happened immediately
      if (profilesRes.ok) store.setProfiles(profilesRes.data);
      diary.flush();
    }
    layout();
    this.showOpening();
    return res;
  },

  // HTTP 401 unknown_device: forget token, clear old household's logbook, and return to the code screen.
  onUnauthorized() {
    if (this.isDemo || this.isConnecting) return;
    ok.cancel();
    earlySearcher.reset();
    shownTracker.reset({ clearStorage: true });
    clearWatchedUndo();
    clearSeenWhy();
    forgetLines({ clearStorage: true });
    keep.clearStorage();
    diary.clearStorage();
    store.clearProfiles();
    store.code = '';
    this.session = null;
    keepFor(SESSION_KEY, 'null');
    this.isConnecting = true;
    if (this.ui) this.showOpening();
  },

  // For the preview (?demo=1): as if this device was never connected.
  disconnect() {
    this.keep();
    earlySearcher.reset();
    store.code = '';
    this.isConnecting = true;
    layout();
    this.showOpening();
  },

  // Log out, on somebody's own page: calls POST /api/disconnect, forgets everything on this device, and shows the code screen.
  async disconnectDevice() {
    if (this.disconnecting) return;
    this.disconnecting = true;
    try {
      ok.cancel();
      earlySearcher.reset();
      shownTracker.reset({ clearStorage: true });
      clearWatchedUndo();
      clearSeenWhy();
      forgetLines({ clearStorage: true });
      keep.clearStorage();
      diary.clearStorage();
      await source.disconnectDevice();
      diary.clearStorage();
      clearLogoToneCache();
      clearLastLanguage();
      try { localStorage.removeItem?.(SESSION_KEY); } catch { /* ignore */ }
      if (this.isDemo) {
        for (const k of [DEMO_SESSION_KEY, DEMO_SETTINGS_KEY, DEMO_HOUSEHOLD_KEY]) {
          try { localStorage.removeItem?.(k); } catch { /* ignore */ }
        }
      } else {
        store.clearProfiles();
        store.household = null;
      }
      store.code = '';
      store.query = '';
      store.genre = null;
      this.session = null;
      this.stack = [HOME];
      this.isConnecting = true;
      layout();
      if (this.ui) this.showOpening();
    } finally {
      this.disconnecting = false;
    }
  },

  choose(id) {
    if (!store.people.some((p) => p.id === id)) return;
    const same = this.session?.profileId === id;
    if (!same) shownTracker.flush({ keepalive: true });
    this.stack = withHomeBase(stackFor(this.session, id).map((s) => ({ ...s })));
    if (!same) { this.finder.only(); earlySearcher.reset(); store.query = ''; store.genre = null; }
    store.profileId = id;
    this.lookAheadStart();
    this.draw();
    if (this.stack.length > 1) guardBack();
  },

  setChrome(on) {
    if (!this.isDemo) return;
    this.keep();
    this.chrome = on;
    layout();
    if (!this.isOpening) this.draw();
  },

  setView(name) {
    if (!VIEWS[name] || name === this.view) return;
    this.keep();
    this.view = name;
    this.mount();
  },

  mount({ deferOpening = false } = {}) {
    const wasOpening = this.isOpening;
    this.isOpening = true; // the old screen is gone, so there is nothing to keep
    this.ui?.destroy();
    layout();
    this.ui = new VIEWS[this.view](screen, this);
    if (wasOpening) { if (!deferOpening) this.showOpening(); }
    else this.draw();
  },
};

// The browser's own Back button does what Back does in the app.
let guarded = false;
function guardBack() {
  if (guarded) return;
  guarded = true;
  history.pushState({ couch: true }, '');
}
// The page never changes the address after its #, so another one was typed or pasted by somebody: that screen opens.
let address = location.hash;
addEventListener('popstate', () => {
  guarded = false;
  const asked = location.hash === address ? null : parse(location.hash);
  address = location.hash;
  if (app.isOpening) return;
  if (asked) {
    app.keep();
    app.stack = asked.name === 'home' ? [{ ...HOME }] : [{ ...HOME }, { route: asked, snap: null }];
    app.draw();
  } else app.back();
  if (!app.isOpening && app.stack.length > 1) guardBack();
});

// Layout ------------------------------------------------------------------

function layout() {
  const { view, chrome } = app;
  document.body.className = `view-${view}${chrome ? ' has-chrome' : ''}`;
  if (isDemo && deck) {
    deck.querySelectorAll('[data-view]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.view === view)));
    deck.querySelectorAll('[data-find]').forEach((b) => b.setAttribute('aria-pressed', String(Number(b.dataset.find) === find.seconds)));
    deck.querySelector('#nothing')?.setAttribute('aria-pressed', String(find.nothing));
    const params = new URLSearchParams(location.search);
    params.set('demo', '1');
    params.set('view', view);
    params.set('chrome', chrome ? '1' : '0');
    params.set('find', String(find.seconds));
    if (find.nothing) params.set('nothing', '1'); else params.delete('nothing');
    if (store.mixed) params.set('art', 'mixed'); else params.delete('art');
    if (app.isConnecting) params.set('connect', '1'); else params.delete('connect');
    if (app.inLanguage) params.set('lang', app.inLanguage); else params.delete('lang');
    if (chosenLevel()) params.set('motion', chosenLevel()); else params.delete('motion');
    if (query.has('wait') || app.wait !== FIRST_WAIT) params.set('wait', String(app.wait));
    deck.querySelectorAll('[data-wait]').forEach((b) => b.setAttribute('aria-pressed', String(Number(b.dataset.wait) === app.wait)));
    deck.querySelectorAll('[data-art]').forEach((b) => b.setAttribute('aria-pressed', String((b.dataset.art === 'mixed') === store.mixed)));
    deck.querySelectorAll('[data-motion]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.motion === level())));
    history.replaceState(history.state, '', `?${params}`);
  }
  fit();
  applyMotion(screen);
}

function fit() {
  const size = app.view === 'tv' ? TV : app.view === 'phone' && app.chrome ? PHONE : null;
  screen.classList.toggle('is-fixed', Boolean(size));
  if (!size) { screen.removeAttribute('style'); return; }
  const scale = Math.min(frame.clientWidth / size.width, frame.clientHeight / size.height, app.view === 'phone' ? 1 : Infinity);
  screen.style.width = `${size.width}px`;
  screen.style.height = `${size.height}px`;
  screen.style.transform = `translate(-50%, -50%) scale(${scale})`;
}
addEventListener('resize', () => { fit(); refit(); });

// Text is cut to whole words by measuring, so measure again when the size or the font changes.
const refit = () => screen.querySelectorAll('.synopsis, .episode-about').forEach(fitWords);
document.fonts?.ready.then(refit);

// Input -------------------------------------------------------------------

// OK works the moment it goes down. Only where holding it does something as well, it waits until it comes up.
const ok = {
  down() {
    if (!app.ui.canHold) { app.ui.key('enter'); return; }
    if (this.timer) return;
    this.node = document.activeElement;
    this.node.classList.add('is-pressed');
    this.timer = setTimeout(() => { this.cancel(); app.ui.hold(); }, HOLD_MS);
  },
  up() {
    if (!this.timer) return;
    this.cancel();
    app.ui.key('enter');
  },
  cancel() {
    clearTimeout(this.timer);
    this.timer = null;
    this.node?.classList.remove('is-pressed');
  },
};
addEventListener('keyup', (event) => { if (app.ui && KEYS[event.key] === 'enter' && app.view === 'tv') ok.up(); });

// Any press starts the count of episodes that played by themselves again, and resets calm-reload timer.
const someoneIsThere = () => { store.unattended = 0; fresh.notePress(); };
screen.addEventListener('pointerdown', someoneIsThere);

const measureKey = (fn) => {
  const t0 = Date.now();
  const out = fn();
  const dt = Date.now() - t0;
  if (dt > 300) setTimeout(() => diary.slow('key', dt), 0);
  return out;
};

let last = 0;
addEventListener('keydown', (event) => {
  if (!app.ui || deck?.contains(event.target)) return;
  someoneIsThere();
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  const field = app.view === 'tv' ? app.ui.activeField : null;
  if (field && field.handleKeyDown(event)) return;
  const typing = event.target?.isConnected && event.target.matches?.('input, select') && event.target.getAttribute('type') !== 'range';
  const key = event.key ?? '';
  const channelKey = CHANNEL_KEYS[key] ?? SAMSUNG_CHANNEL_KEYS[event.keyCode];
  if (channelKey) {
    event.preventDefault();
    if (event.repeat && (channelKey === 'channelList' || event.timeStamp - last < REPEAT_MS)) return;
    last = event.timeStamp;
    diary.noteKey(channelKey);
    measureKey(() => app.ui.player?.mediaKey?.(channelKey));
    return;
  }
  const isSamsungBack = event.keyCode === SAMSUNG_BACK_CODE || key === 'XF86Back';
  if (!typing && !isSamsungBack && app.view === 'tv' && (!app.isOpening || app.isConnecting) && (key.length === 1 && /[\p{L}\p{N} ]/u.test(key) || key === 'Backspace')) {
    if (event.repeat && /^\d$/.test(key)) { event.preventDefault(); return; }
    if (measureKey(() => app.ui.type(key))) { event.preventDefault(); return; }
  }
  if (!typing && app.view === 'desktop' && /^\d$/.test(key) && !event.repeat && app.ui.player?.type?.(key)) { event.preventDefault(); return; }
  const name = isSamsungBack ? 'back' : (KEYS[key] ?? (app.view === 'desktop' && app.ui.player && !app.ui.loading ? PLAYER_KEYS[key.toLowerCase()] : null));
  if (name === 'space' && event.target.matches?.('button')) { tap(event.target); return; } // the browser presses it
  if (!name) return;
  const isTvArrow = app.view === 'tv' && (name === 'up' || name === 'down' || name === 'left' || name === 'right');
  if (typing && !(isTvArrow || key === 'Escape' || isSamsungBack || (key === 'ArrowDown' && event.target.type === 'search'))) return;
  // A held key moves at a speed the eye can follow, and never presses a button twice.
  if (event.repeat && (['enter', 'back', 'space', 'mute', 'full', 'subtitles'].includes(name) || event.timeStamp - last < REPEAT_MS)) { event.preventDefault(); return; }
  last = event.timeStamp;
  diary.noteKey(name);
  if (app.view === 'tv') {
    event.preventDefault();
    if (name === 'enter') { measureKey(() => ok.down()); return; }
    ok.cancel();
    measureKey(() => app.ui.key(name));
    return;
  }
  if (app.isOpening) {
    if (name === 'back') { event.preventDefault(); measureKey(() => app.back()); }
    return;
  }
  const handled = measureKey(() => app.ui.key(name));
  if (handled) event.preventDefault();
  else if (name === 'enter' && event.target.matches?.('button')) tap(event.target);
});

// Normalized TV/Android remote keys forwarded by the shell bridge.
onShellKey(({ action } = {}) => {
  if (!action || !app.ui) return;
  someoneIsThere();
  diary.noteKey(action);
  if (action === 'exit') { exitShell(); return; }
  if (['up', 'down', 'left', 'right', 'enter', 'back'].includes(action)) {
    measureKey(() => {
      if (app.view === 'tv') {
        const field = app.ui.activeField;
        if (field && field.handleAction(action)) return;
        app.ui.key(action);
      } else if (action === 'back') app.back();
      else if (!app.isOpening) app.ui.key(action);
    });
    return;
  }
  measureKey(() => app.ui.player?.mediaKey?.(action));
});

// On the TV, coming back from the background counts as opening the app.
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'hidden') {
    ok.cancel();
    shownTracker.flush({ keepalive: true });
    app.keep();
    if (fresh.onHidden()) return;
    if (app.view === 'tv' && !app.isOpening && !app.isAlone) app.reopen();
  }
});
addEventListener('pagehide', () => {
  shownTracker.flush({ keepalive: true });
  app.keep();
});

// Preview bar and remote (?demo=1 only) ------------------------------------

function showEnding(asleep) {
  store.unattended = asleep ? store.me.options.askAfter || 0 : 0;
  app.ui.player.toEnding();
}

if (isDemo && deck) {
  deck.addEventListener('mousedown', (event) => event.preventDefault());
  const isOk = (event) => app.view === 'tv' && event.target.closest('[data-key]')?.dataset.key === 'enter';
  deck.addEventListener('pointerdown', (event) => { if (event.target.closest('[data-key]')) someoneIsThere(); if (isOk(event)) ok.down(); });
  deck.addEventListener('pointerup', (event) => { if (isOk(event)) ok.up(); });
  deck.addEventListener('pointerout', (event) => { if (isOk(event)) ok.cancel(); });
  deck.addEventListener('click', (event) => {
    const button = event.target.closest('button');
    if (!button) return;
    if (button.dataset.view) app.setView(button.dataset.view);
    else if (button.id === 'hide') app.setChrome(false);
    else if (button.id === 'leave') leaveAndReopen();
    else if (button.dataset.find) setFind({ seconds: Number(button.dataset.find) });
    else if (button.dataset.ending && app.ui.player) showEnding(button.dataset.ending === 'ask');
    else if (button.dataset.wait) setWait(Number(button.dataset.wait));
    else if (button.id === 'disconnect') app.disconnect();
    else if (button.dataset.code) { if (!app.isConnecting) app.disconnect(); app.ui.code.fill(button.dataset.code); }
    else if (button.dataset.art) setArt(button.dataset.art === 'mixed');
    else if (button.dataset.motion) { setLevel(button.dataset.motion); layout(); }
    else if (button.id === 'nothing') setFind({ nothing: !find.nothing });
    else if (button.dataset.key === 'enter' && event.detail) return; // pressed below, so that it can be held
    else if (button.dataset.key && app.view === 'tv') app.ui.key(button.dataset.key);
  });

  function setFind(change) {
    Object.assign(find, change);
    app.finder.reset();
    if (app.isConnecting) { layout(); return; }
    if (app.isOpening) app.lookAheadOpening();
    else {
      app.lookedFor.clear();
      app.lookAheadStart();
      if (app.ui.loading) app.ui.loading.search(); else app.lookAhead();
    }
    layout();
  }

  function setWait(wait) {
    app.wait = wait;
    app.ui.loading?.draw();
    layout();
  }

  function setArt(mixed) {
    store.mixed = mixed;
    if (app.isOpening) app.showOpening(); else { app.keep(); app.draw(); }
    layout();
  }

  const trailerState = deck.querySelector('#trailer');
  watchTrailer((state, reason) => { if (trailerState) trailerState.textContent = reason ? `${state}: ${reason}` : state; });

  function leaveAndReopen() {
    if (screen.classList.contains('is-away')) return;
    app.reopen();
    screen.classList.add('is-away');
    setTimeout(() => screen.classList.remove('is-away'), LEAVE_MS);
  }
}

// Start -------------------------------------------------------------------

function readDemoSettings() {
  try { return JSON.parse(localStorage.getItem(DEMO_SETTINGS_KEY)); } catch { return null; }
}

// Checks a stored session before using it. Anything odd means a fresh start.
function readSession() {
  try {
    const saved = JSON.parse(localStorage.getItem(SESSION_KEY));
    if (!store.people.some((p) => p.id === saved?.profileId) || !Array.isArray(saved.stack) || !Number.isFinite(saved.at)) return null;
    const stack = saved.stack.map((s) => ({ route: check(s.route), snap: s.snap && typeof s.snap === 'object' ? s.snap : null }));
    if (!stack.length || stack.length > 50 || stack.some((s) => !s.route)) return null;
    const titleId = isDemo ? title(saved.titleId)?.id : (typeof saved.titleId === 'string' ? saved.titleId : null);
    return makeSession(saved.profileId, stack, titleId, saved.at);
  } catch {
    return null;
  }
}

function firstDemoVisit() {
  const [first] = store.people;
  return makeSession(first.id, [HOME], first.continue[0]?.id, Date.now() - 40 * 60 * 1000);
}

function readDemoHousehold() {
  try { return source.demo.household(localStorage.getItem(DEMO_HOUSEHOLD_KEY))?.id; } catch { return null; }
}

let pendingResume = isDemo ? null : fresh.consumeResume();

function applyPendingResume() {
  if (!pendingResume || app.isConnecting || !app.session) return false;
  const id = pendingResume.profileId;
  if (!store.people.some((p) => p.id === id) || app.session.profileId !== id) return false;
  pendingResume = null;
  store.profileId = id;
  app.stack = withHomeBase(app.session.stack.map((s) => ({ ...s })));
  app.isOpening = false;
  return true;
}

// Peeks at the remembered person id before profiles arrive, so phone/desktop does not flash "Who's watching".
function savedSessionProfileId() {
  try {
    const saved = JSON.parse(localStorage.getItem(SESSION_KEY));
    return typeof saved?.profileId === 'string' && saved.profileId ? saved.profileId : null;
  } catch {
    return null;
  }
}

// On phone and laptop, go straight on as the remembered person. Within RECENT_MS the whole stack comes back
// (with a film or episode player paused at its place); after that, Home.
function restorePersonalSession() {
  if (app.view === 'tv' || app.isConnecting || !app.session) return false;
  const id = app.session.profileId;
  if (!store.people.some((p) => p.id === id)) return false;
  const now = Date.now();
  const recent = isRecent(app.session, now);
  store.profileId = id;
  app.stack = withHomeBase(stackFor(app.session, id, now).map((layer) => ({ ...layer, snap: layer.snap ? { ...layer.snap } : null })));
  if (recent) {
    const top = app.stack[app.stack.length - 1];
    if (top?.route?.name === 'play' && !top.route.channel) {
      const prevSnap = top.snap?.view === app.view ? top.snap : null;
      const prevPlayer = top.snap?.player ?? null;
      top.snap = { ...(prevSnap ?? {}), view: app.view, player: { ...(prevPlayer ?? {}), startPaused: true, paused: true } };
    }
  }
  app.isOpening = false;
  return true;
}

async function refreshProfilesInBackground(asked = null) {
  const abilities = () => ['liveTv', 'lists', 'watched', 'history', 'dislike', 'elsewhere', 'keep'].map((name) => source.can(name)).join();
  const sig = (list) => list.map((p) => `${p.id}:${p.name}:${p.animal}:${p.colour}:${p.options?.language ?? ''}`).join(',');
  const before = abilities();
  const hadLists = source.can('lists');
  const beforeIds = sig(store.people);
  let [profilesRes] = await Promise.all([asked ?? source.profiles(), source.languages(), source.health(), earlyLangJob]);
  keep.onHealthReady();
  if (!app.isConnecting && asked && !profilesRes.ok && !profilesRes.unauthorized && source.hasAnswered()) {
    profilesRes = await source.profiles();
  }
  if (app.isConnecting || !profilesRes.ok) return;
  store.setProfiles(profilesRes.data);
  const afterIds = sig(store.people);
  if (!app.isOpening && store.profileId && !store.people.some((p) => p.id === store.profileId)) {
    app.session = null;
    keepFor(SESSION_KEY, 'null');
    store.profileId = null;
    app.stack = [HOME];
    app.showOpening();
    return;
  }
  if (app.session && !store.people.some((p) => p.id === app.session.profileId)) {
    app.session = null;
    keepFor(SESSION_KEY, 'null');
  }
  if (!app.session) app.session = readSession();
  const coldWanted = wanted ?? parse(location.hash);
  if (coldWanted && app.isOpening && !beforeIds && store.people.length) {
    const pickedProfile = store.people.find((p) => p.id === query.get('profile'))?.id ?? app.session?.profileId ?? store.people[0].id;
    store.profileId = pickedProfile;
    app.stack = coldWanted.name === 'home' ? [{ ...HOME }] : [{ ...HOME }, { route: coldWanted, snap: null }];
    app.draw();
    if (app.stack.length > 1) guardBack();
    return;
  }
  if (app.isOpening && applyPendingResume()) {
    app.draw();
    if (app.stack.length > 1) guardBack();
    return;
  }
  if (app.isOpening && restorePersonalSession()) {
    app.draw();
    if (app.stack.length > 1) guardBack();
    return;
  }
  if (app.isOpening && (beforeIds !== afterIds || !beforeIds)) {
    if (!app.session && savedSessionProfileId()) keepFor(SESSION_KEY, 'null');
    app.showOpening();
    return;
  }
  if (profilesRes.imagesChanged || hadLists !== source.can('lists')) forgetLines();
  if (!app.isOpening && (beforeIds !== afterIds || profilesRes.imagesChanged || before !== abilities() || app.wantedLanguage(store.profileId) !== app.langWanted)) {
    if (app.here?.route?.name !== 'play' && !app.ui?.cancelDownload && !app.ui?.ask) {
      if (app.here?.route?.name === 'live') app.keep();
      app.draw({ quiet: true });
    }
  }
}

const wanted = parse(location.hash);
store.unattended = 0;
store.code = '';
app.inLanguage = isLanguage(query.get('lang')) || query.get('lang') === STRETCHED ? query.get('lang') : null;
setLevel(LEVELS.includes(query.get('motion')) ? query.get('motion') : null);
bindPress(screen);
bindContext(screen, app);
freeze(Number(query.get('face')));

if (isDemo) {
  store.settings = readDemoSettings();
  store.household = readDemoHousehold() ?? 'family';
  if (profile(query.get('profile')) && !store.people.some((p) => p.id === query.get('profile'))) store.household = 'family';
  app.isConnecting = query.get('connect') === '1';
  const savedSession = readSession();
  app.session = savedSession ?? firstDemoVisit();
  if (wanted && !app.isConnecting) {
    store.profileId = profile(query.get('profile'))?.id ?? app.session.profileId;
    app.stack = wanted.name === 'home' ? [{ ...HOME }] : [{ ...HOME }, { route: wanted, snap: null }];
    app.isOpening = false;
  } else if (!app.isConnecting && savedSession && restorePersonalSession()) {
    app.lookAheadStart();
  }
  diary.start(app, { screen, isDemo: true });
  app.mount();
  if (!app.isOpening && app.stack.length > 1) guardBack();
  if (app.ui.player) {
    if (query.has('part')) app.ui.player.toPart(query.get('part'));
    if (query.has('ending')) showEnding(query.get('ending') === 'ask');
    if (query.has('menu')) app.ui.player.showMenu(query.get('menu'));
  }
} else {
  source.onUnauthorized(() => app.onUnauthorized());
  source.onStatus((away) => { keep.onSourceStatus(away); paintAway(away); });
  source.onStalePicture(() => app.refreshStale());
  setApiCallObserver((info) => diary.call(info));
  const rememberedProfileId = () => query.get('profile') ?? app.session?.profileId ?? savedSessionProfileId();
  keep.start(app, {
    onOffline: (isOff) => paintAway(isOff || source.isAway()),
    onOnline: () => { if (!app.isConnecting && app.ui) refreshProfilesInBackground(); },
    savedProfileId: rememberedProfileId,
  });
  const begin = (asked = null) => {
    app.isConnecting = !source.isConnected();
    let deferOpening = false;
    const startOffline = !app.isConnecting && app.view === 'phone' && keep.canOffline() && (!keep.isOnline() || keep.isOffline());
    if (!app.isConnecting) {
      const cached = source.cachedProfiles();
      if (cached?.length) {
        store.setProfiles(cached);
        app.session = readSession();
      }
      if (startOffline) {
        const offlineProfileId = rememberedProfileId();
        keep.enterOfflineMode({ initial: true, savedProfileId: offlineProfileId });
        if (wanted?.name === 'play' && !wanted.channel && keep.playable(wanted)) {
          app.stack = [{ route: { name: 'saved' }, snap: null }, { route: wanted, snap: null }];
        } else if (wanted?.name === 'title' && keep.doneEntriesForTitle(wanted.id, store.profileId).length > 0) {
          app.stack = [{ route: { name: 'saved' }, snap: null }, { route: wanted, snap: null }];
        } else {
          app.stack = [{ route: { name: 'saved' }, snap: null }];
        }
        app.isOpening = false;
      } else if (cached?.length) {
        if (wanted && store.people.length) {
          const pickedProfile = store.people.find((p) => p.id === query.get('profile'))?.id ?? app.session?.profileId ?? store.people[0].id;
          store.profileId = pickedProfile;
          app.stack = wanted.name === 'home' ? [{ ...HOME }] : [{ ...HOME }, { route: wanted, snap: null }];
          app.isOpening = false;
        } else if (!applyPendingResume()) {
          restorePersonalSession();
        }
      } else if (app.view !== 'tv' && !wanted && (pendingResume || savedSessionProfileId())) {
        deferOpening = true;
      }
    }
    diary.start(app, { screen, isDemo: false });
    app.mount({ deferOpening });
    if (!app.isOpening && app.stack.length > 1) guardBack();
    const startMs = Date.now() - bootAt;
    if (startMs > 1000) diary.slow('start', startMs);
    if (!app.isConnecting && !startOffline) {
      keep.watchFirstAnswer();
      refreshProfilesInBackground(asked);
    }
    fresh.start(app, { isDemo: false });
  };
  if (earlyLangJob && !isLoaded(earlyLangHint)) {
    const asked = source.isConnected() && !(app.view === 'phone' && keep.canOffline() && !keep.isOnline()) ? source.profiles() : null; // meanwhile, because this takes as long
    Promise.race([earlyLangJob, new Promise((done) => setTimeout(done, WORDS_WAIT_MS))]).then(() => begin(asked));
  } else begin();
}
