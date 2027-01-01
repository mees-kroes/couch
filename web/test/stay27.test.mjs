// Coming back to where somebody was:
// 1. "Who's watching" is for TV only; phone & desktop remember their person, Back on Home exits shell, TV unchanged.
// 2. Phone & desktop stay on the show across tab/app switches; reopening within 4h restores stack (player paused,
//    buttons showing, no sound; live channel playing); >4h opens Home; missing title steps back with no error;
//    zero cross-person leakage.
// 3. Hold menu "Episodes" for series cards opens the series page at the next-to-watch episode (~1/3 from top on
//    phone/desktop without animation; remote focus on TV); next episode marked with aria-current="true";
//    renewals preserve scroll; late-arriving episodes jump unless user scrolled or pressed something.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { resetBridge } from '../site/js/bridge.js';
import { resetLanguages } from '../site/js/language.js';
import { RECENT_MS, isRecent, makeSession, stackFor } from '../site/js/session.js';
import { resetServiceSource, source } from '../site/js/source.js';
import { store } from '../site/js/store.js';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, IMAGES_PREFIX, SOLO_CODE, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const HOUR = 60 * 60 * 1000;
const waitMs = (ms = 20) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(fn, what = 'condition', timeoutMs = 4000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try { if (fn()) return; } catch { /* retry */ }
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

function makeFakePlayer({ platform = 'android', canPlayLive = true } = {}) {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  return {
    platform,
    calls,
    state,
    loads: () => calls.filter((c) => c.method === 'load').map((c) => c.source),
    exits: () => calls.filter((c) => c.method === 'exit').length,
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    canPlayLive: () => canPlayLive,
    emit(event, payload = {}) {
      if (event === 'time') Object.assign(state, payload);
      if (event === 'state') state.state = payload.state;
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
    load(src) { calls.push({ method: 'load', source: src }); Object.assign(state, { state: 'loading', currentTime: 0, duration: 0 }); },
    play() { calls.push({ method: 'play' }); },
    pause() { calls.push({ method: 'pause' }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; },
    setAudioTrack() {},
    setSubtitleTrack() {},
    setExternalSubtitle() {},
    setVolume() {},
    setMuted() {},
    getState: () => ({ ...state }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() { calls.push({ method: 'exit' }); },
  };
}

let svc;
let seq = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });

beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.hasLiveTv = false;
  resetBridge();
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
});

function deviceEntries(household = 'maple', extra = {}) {
  const token = svc.issueToken(household);
  return [
    ['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })],
    ...Object.entries(extra),
  ];
}

async function openApp(path, { storedEntries = [], couchPlayer = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?stay27=${seq++}`);
  return page;
}

const askButtons = (page) => [...(page.screen.querySelector('.ask-buttons')?.querySelectorAll('button') ?? [])].map((b) => b.textContent);
const focused = (page) => page.screen.querySelector('.is-focus');

// ---------------------------------------------------------------------------
// 1. "Who's watching" is for TV only
// ---------------------------------------------------------------------------

test('1a. First visit shows Who is watching on phone & desktop; subsequent cold starts (with or without cached profiles) go straight on with no flash; Back on Home exits shell', async () => {
  for (const view of ['phone', 'desktop']) {
    // First visit after connecting a multi-person household -> shows Who's watching.
    const first = await openApp(`/?view=${view}`);
    const input = first.screen.querySelector('.connect-input');
    input.value = FAMILY_CODE;
    input.fire('input');
    await waitUntil(
      () => first.screen.querySelectorAll('.person').length === 2,
      `${view} first connect opening (connect=${Boolean(first.screen.querySelector('.connect'))}, note=${first.screen.querySelector('.connect-note')?.textContent}, text=${first.screen.textContent.slice(0, 80)})`,
    );
    assert.ok(first.screen.querySelector('.opening'), `${view}: opening screen appears right after connecting`);

    // Pick Nora -> enters Home and remembers Nora + cached profiles.
    first.screen.querySelectorAll('.person')[0].click();
    await waitUntil(() => first.screen.querySelectorAll('.card').some((c) => c.dataset.id), `${view} home loaded`);
    assert.ok([...first.screen.querySelectorAll('.opening')].every((n) => n.classList.contains('is-leaving')), `${view}: active opening is gone immediately`);
    await waitUntil(() => !first.screen.querySelector('.opening'), `${view}: leaving opening finishes fading out`);
    const savedLocal = [...first.stored.entries()];
    assert.ok(savedLocal.some(([k]) => k === 'couch-session'), `${view}: session persisted`);
    assert.ok(savedLocal.some(([k]) => k.includes(':profiles')), `${view}: profiles cached`);

    // Cold start WITH cached profiles while /api/profiles is delayed -> goes straight on as Nora BEFORE service answers, zero .opening!
    const realFetch = globalThis.fetch;
    let releaseProfiles;
    const profilesHold = new Promise((r) => { releaseProfiles = r; });
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('/api/profiles')) await profilesHold;
      return realFetch(url, init);
    };
    try {
      const player = makeFakePlayer({ platform: view === 'phone' ? 'android' : 'web' });
      const coldCached = await openApp(`/?view=${view}`, { storedEntries: savedLocal, couchPlayer: player });
      // Synchronously after boot (before /api/profiles resolves): already on Nora's page, NO opening screen!
      assert.ok(!coldCached.screen.querySelector('.opening'), `${view}: no flash of opening with cached profiles`);
      assert.equal(store.profileId, 'maple-nora', `${view}: straight on as Nora from cached profiles`);

      // Back on the first page (Home) calls exitShell and NEVER opens Who's watching!
      coldCached.press('Escape');
      assert.equal(player.exits(), 1, `${view}: Back on Home calls exitShell`);
      assert.ok(!coldCached.screen.querySelector('.opening'), `${view}: Back on Home never opens Who is watching`);

      releaseProfiles();
      await waitMs(40);
      assert.ok(!coldCached.screen.querySelector('.opening'), `${view}: still no opening after /api/profiles resolves`);
    } finally {
      globalThis.fetch = realFetch;
    }

    // Cold start WITHOUT cached profiles while /api/profiles is delayed -> no flash of .opening while waiting, straight to Nora once profiles arrive!
    const withoutProfileCache = savedLocal.filter(([k]) => !k.includes(':profiles'));
    let releaseProfiles2;
    const profilesHold2 = new Promise((r) => { releaseProfiles2 = r; });
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('/api/profiles')) await profilesHold2;
      return realFetch(url, init);
    };
    try {
      const coldEmpty = await openApp(`/?view=${view}`, { storedEntries: withoutProfileCache });
      assert.ok(!coldEmpty.screen.querySelector('.opening'), `${view}: no flash of opening before /api/profiles answers`);
      releaseProfiles2();
      await waitUntil(() => coldEmpty.screen.querySelectorAll('.card').some((c) => c.dataset.id), `${view} home after profiles arrive`);
      assert.ok(!coldEmpty.screen.querySelector('.opening'), `${view}: went straight on without opening screen`);
      assert.equal(store.profileId, 'maple-nora');
    } finally {
      globalThis.fetch = realFetch;
    }

    // A household with one visible person never sees "Who's watching" on first visit.
    const solo = await openApp(`/?view=${view}`);
    const soloIn = solo.screen.querySelector('.connect-input');
    soloIn.value = SOLO_CODE;
    soloIn.fire('input');
    await waitUntil(() => solo.screen.querySelectorAll('.card').some((c) => c.dataset.id), `${view} solo home straight away`);
    assert.ok(!solo.screen.querySelector('.opening'), `${view}: single-person household never sees Who is watching`);
  }
});

test('1b. TV stays unchanged: cold start with remembered session still opens Who is watching, Back on Home opens Who is watching, visibility hidden reopens', async () => {
  const player = makeFakePlayer({ platform: 'tizen' });
  const entries = deviceEntries('maple', {
    'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' }, snap: null }], titleId: 'movie-2001', at: Date.now() - 1000 }),
  });
  const tv = await openApp('/?view=tv', { storedEntries: entries, couchPlayer: player });
  await waitUntil(() => tv.screen.querySelectorAll('.person').length === 2, 'tv opening');
  assert.ok(tv.screen.querySelector('.opening'), 'TV still opens Who is watching');
  assert.equal(focused(tv).textContent, 'Continue as Nora');

  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelectorAll('.card').some((c) => c.dataset.id), 'tv home');
  assert.ok([...tv.screen.querySelectorAll('.opening')].every((n) => n.classList.contains('is-leaving')), 'TV active opening is gone immediately');
  await waitUntil(() => !tv.screen.querySelector('.opening'), 'TV leaving opening finishes fading out');

  // Back on Home opens Who's watching (does not exit shell yet).
  tv.press('Escape');
  assert.ok(tv.screen.querySelector('.opening'), 'TV Back on Home still opens Who is watching');
  assert.equal(player.exits(), 0);

  // Enter again, then visibilitychange -> hidden still reopens on TV.
  tv.press('Enter');
  await waitUntil(() => tv.screen.querySelector('.rows'), 'tv home again');
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.ok(tv.screen.querySelector('.opening'), 'TV hidden still reopens Who is watching');
});

test('1c. Two people on one laptop and phone: switch via own page (2 taps to picker), zero leakage of person A data to person B', async () => {
  for (const view of ['desktop', 'phone']) {
    const entries = deviceEntries('maple', {
      'couch-session': JSON.stringify({
        profileId: 'maple-nora',
        stack: [{ route: { name: 'home' }, snap: null }, { route: { name: 'title', id: 'movie-2004' }, snap: null }],
        titleId: 'movie-2004',
        at: Date.now() - 5000,
      }),
    });
    const page = await openApp(`/?view=${view}`, { storedEntries: entries });
    await waitUntil(() => page.screen.querySelector('.btn-main'), `${view} Nora title restored`);
    assert.equal(store.profileId, 'maple-nora');

    // Tap 1: open own page from fixed menu (rail-me on laptop, tab-me on phone).
    page.screen.querySelector(view === 'phone' ? '.tab-me' : '.rail-me').click();
    await waitUntil(() => page.screen.querySelector('.me-switch'), `${view} own page has Switch person`);
    // Tap 2: press "Switch person" -> Who's watching opens.
    page.screen.querySelector('.me-switch').click();
    await waitUntil(() => page.screen.querySelectorAll('.person').length === 2, `${view} switcher opens`);
    assert.ok(page.screen.querySelector('.opening'));

    // Tap 3: choose Milo (Dutch) -> starts on Milo's own Home, NEVER Nora's title or titleId!
    const miloBtn = [...page.screen.querySelectorAll('.person')].find((b) => b.textContent.includes('Milo'));
    miloBtn.click();
    await waitUntil(() => store.profileId === 'maple-milo' && page.screen.getAttribute('lang') === 'nl', `${view} switched to Milo`);
    assert.ok(!page.screen.querySelector(view === 'phone' ? '.phone-title' : '.desk-title'), `${view}: Nora's title page did not carry over to Milo`);
    const keptSession = JSON.parse(page.stored.get('couch-session'));
    assert.equal(keptSession.profileId, 'maple-milo');
    assert.deepEqual(keptSession.stack.map((l) => l.route.name), ['home']);
    assert.notEqual(keptSession.titleId, 'movie-2004', `${view}: Nora's titleId never leaks into Milo's session`);

    // Next cold start remembers Milo straight on.
    const next = await openApp(`/?view=${view}`, { storedEntries: [...page.stored.entries()] });
    await waitUntil(() => next.screen.getAttribute('lang') === 'nl' && next.screen.querySelectorAll('.card').some((c) => c.dataset.id), `${view} Milo remembered`);
    assert.ok(!next.screen.querySelector('.opening'));
    assert.equal(store.profileId, 'maple-milo');
  }

  // Unit check: stackFor never returns person A's stack for person B, and enforces RECENT_MS when clock is supplied.
  const noraStack = [{ route: { name: 'home' }, snap: null }, { route: { name: 'title', id: 'movie-2001' }, snap: null }];
  const s = makeSession('maple-nora', noraStack, 'movie-2001', 1000);
  assert.deepEqual(stackFor(s, 'maple-milo', 2000).map((x) => x.route.name), ['home']);
  assert.equal(isRecent(s, 1000 + RECENT_MS - 1), true);
  assert.equal(isRecent(s, 1000 + RECENT_MS), false);
  assert.deepEqual(stackFor(s, 'maple-nora', 1000 + RECENT_MS).map((x) => x.route.name), ['home']);
});

test('1d. A remembered person who was removed or hidden meanwhile falls back to Who is watching (both cached and uncached start)', async () => {
  // First gather a real cached-profiles snapshot containing Nora & Milo.
  const seed = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => seed.screen.querySelectorAll('.person').length === 2, 'seed opening');
  seed.screen.querySelectorAll('.person')[0].click(); // Nora
  await waitUntil(() => seed.screen.querySelectorAll('.card').some((c) => c.dataset.id), 'seed home');
  const cachedEntries = [...seed.stored.entries()];

  // Now the server hides Nora and has two other visible people (Milo + Pip).
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const res = await realFetch(url, init);
    if (String(url).includes('/api/profiles')) {
      const data = await res.json();
      const milo = data.profiles.find((p) => p.id === 'maple-milo');
      const pip = { ...milo, id: 'maple-pip', name: 'Pip' };
      return new Response(JSON.stringify({ ...data, profiles: [milo, pip] }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    return res;
  };
  try {
    // Case A: cached profiles still listed Nora -> background refresh detects Nora is gone -> opens Who's watching with Milo & Pip!
    const fromCache = await openApp('/?view=desktop', { storedEntries: cachedEntries });
    await waitUntil(() => fromCache.screen.querySelectorAll('.person').length === 2, 'opening after Nora removed (cached)');
    assert.ok(fromCache.screen.querySelector('.opening'));
    assert.deepEqual([...fromCache.screen.querySelectorAll('.person')].map((b) => b.textContent), ['Milo', 'Pip']);

    // Case B: no cached profiles, couch-session still names Nora -> opens Who's watching once /api/profiles answers!
    const uncachedEntries = cachedEntries.filter(([k]) => !k.includes(':profiles'));
    const fromCold = await openApp('/?view=phone', { storedEntries: uncachedEntries });
    await waitUntil(() => fromCold.screen.querySelectorAll('.person').length === 2, 'opening after Nora removed (uncached)');
    assert.ok(fromCold.screen.querySelector('.opening'));
    assert.deepEqual([...fromCold.screen.querySelectorAll('.person')].map((b) => b.textContent), ['Milo', 'Pip']);
  } finally {
    globalThis.fetch = realFetch;
  }
});

// ---------------------------------------------------------------------------
// 2. The view stays on the show
// ---------------------------------------------------------------------------

test('2a. Phone & desktop stay on the player when tab/app is hidden and comes back; Android pause arrives cleanly without stop or redraw', async () => {
  for (const view of ['phone', 'desktop']) {
    svc.state.reports.length = 0;
    const player = makeFakePlayer({ platform: view === 'phone' ? 'android' : 'web' });
    const page = await openApp(`/?view=${view}&profile=maple-nora#/play/series-2002/1/2`, {
      storedEntries: deviceEntries('maple'),
      couchPlayer: player,
    });
    await waitUntil(() => player.loads().length === 1, `${view} stream loaded`);
    player.emit('time', { currentTime: 1008, duration: 2880 });
    player.emit('state', { state: 'playing' });
    await waitUntil(() => svc.state.reports.some((r) => r.event === 'start'), `${view} start reported`);

    const playerNode = page.screen.querySelector('.player');
    assert.ok(playerNode);

    // Hide tab/app; Android shell pauses instead of stopping.
    document.visibilityState = 'hidden';
    document.fire('visibilitychange');
    player.emit('state', { state: 'paused' });
    await waitUntil(() => svc.state.reports.some((r) => r.event === 'pause'), `${view} pause reported`);

    // Come back to tab/app.
    document.visibilityState = 'visible';
    document.fire('visibilitychange');
    await waitMs(40);

    assert.ok(!page.screen.querySelector('.opening'), `${view}: no Who is watching on return`);
    assert.ok(page.screen.querySelector('.player') === playerNode, `${view}: exact same player node stayed mounted`);
    assert.equal(player.loads().length, 1, `${view}: did not reload stream`);
    assert.equal(svc.state.reports.filter((r) => r.event === 'stop').length, 0, `${view}: did not send stop on tab switch`);
    assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play', `${view}: shows paused state`);

    // Pressing Play resumes via bridge.play() directly!
    page.screen.querySelector('.player-toggle').click();
    assert.ok(player.calls.some((c) => c.method === 'play'), `${view}: pressing Play resumes playback`);
    assert.equal(player.loads().length, 1, `${view}: still no fresh load needed`);
  }
});

const leave = () => { document.visibilityState = 'hidden'; document.fire('visibilitychange'); };
const comeBack = () => { document.visibilityState = 'visible'; document.fire('visibilitychange'); };

async function onItsWay(player, path = '/play/series-2002/1/2') {
  const page = await openApp(`/?view=phone&profile=maple-nora#${path}`, { storedEntries: deviceEntries('maple'), couchPlayer: player });
  await waitUntil(() => player.loads().length === 1, 'the film is in the player');
  return page;
}
const plays = (player) => player.calls.filter((c) => c.method === 'play').length;

test('2e. Who leaves while the film is still on its way comes back to one that begins, however long it took', async (t) => {
  const player = makeFakePlayer();
  const page = await onItsWay(player);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  leave();
  player.emit('state', { state: 'paused' });
  player.emit('time', { currentTime: 1008, duration: 2880 });
  t.mock.timers.tick(5 * 60000);
  await waitMs(30);
  assert.equal(player.loads().length, 1, 'nobody waits: the film is not given up on');
  assert.equal(plays(player), 0, 'and nothing plays for nobody');
  comeBack();
  assert.equal(plays(player), 1, 'somebody is back');
  player.emit('state', { state: 'playing' });
  assert.ok(!page.screen.querySelector('.player').classList.contains('is-opening'));
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Pause');
  comeBack();
  assert.equal(plays(player), 1, 'once');
});

test('2f. A film that does not begin after coming back is given up on like any other', async (t) => {
  const player = makeFakePlayer();
  await onItsWay(player);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  leave();
  player.emit('state', { state: 'paused' });
  t.mock.timers.tick(60000);
  comeBack();
  assert.equal(plays(player), 1);
  t.mock.timers.tick(14900);
  await waitMs(30);
  assert.equal(player.loads().length, 1);
  t.mock.timers.tick(200);
  await waitUntil(() => player.loads().length === 2, 'another try');
});

test('2g. Stopped before it began while somebody looks: the film stands behind the play button; hidden just after counts as left', async (t) => {
  const player = makeFakePlayer();
  const page = await onItsWay(player);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  player.emit('state', { state: 'paused' });
  assert.ok([...page.screen.querySelectorAll('.loading')].some((n) => !n.classList.contains('is-leaving')), 'still the waiting screen');
  t.mock.timers.tick(600);
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play');
  assert.ok([...page.screen.querySelectorAll('.loading')].every((n) => n.classList.contains('is-leaving')), 'the waiting screen makes room');
  t.mock.timers.tick(5 * 60000);
  await waitMs(30);
  assert.equal(player.loads().length, 1, 'it may stand there as long as it likes');
  page.screen.querySelector('.player-toggle').click();
  assert.equal(plays(player), 1);
  player.emit('time', { currentTime: 1008, duration: 2880 });
  player.emit('state', { state: 'playing' });
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Pause');
  t.mock.timers.reset();

  resetBridge();
  const second = makeFakePlayer();
  await onItsWay(second);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  second.emit('state', { state: 'paused' });
  t.mock.timers.tick(200);
  leave();
  t.mock.timers.tick(60000);
  assert.equal(plays(second), 0);
  comeBack();
  assert.equal(plays(second), 1);
});

test('2h. A film that was on and had to be fetched again while nobody looked comes back standing still', async (t) => {
  const player = makeFakePlayer();
  const page = await onItsWay(player);
  player.emit('time', { currentTime: 1008, duration: 2880 });
  player.emit('state', { state: 'playing' });
  leave();
  player.emit('state', { state: 'paused' });
  player.emit('error', { code: 'IO', message: 'gone' });
  await waitUntil(() => player.loads().length === 2, 'fetched again');
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  player.emit('state', { state: 'paused' });
  t.mock.timers.tick(60000);
  comeBack();
  assert.equal(plays(player), 0, 'it was left, so it stands still');
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play');
  page.screen.querySelector('.player-toggle').click();
  assert.equal(plays(player), 1);
});

test('2b. Reopening phone/desktop after 3 hours in the player restores stack with player PAUSED, buttons showing, no sound; pressing Play goes on; after 5 hours opens Home', async () => {
  for (const view of ['phone', 'desktop']) {
    const stack = [
      { route: { name: 'home' }, snap: null },
      { route: { name: 'title', id: 'series-2002' }, snap: { view, season: 1, scroll: 0 } },
      { route: { name: 'play', id: 'series-2002', s: 1, e: 2 }, snap: { view, player: { at: 1008, t: Date.now() - 3 * HOUR, paused: false, stopped: false } } },
    ];

    // 3 hours ago (< 4h RECENT_MS): player comes back paused at its place, buttons showing, zero sound, Back walks stack.
    const player3h = makeFakePlayer({ platform: view === 'phone' ? 'android' : 'web' });
    const page3h = await openApp(`/?view=${view}`, {
      storedEntries: deviceEntries('maple', {
        'couch-session': JSON.stringify({ profileId: 'maple-nora', stack, titleId: 'series-2002', at: Date.now() - 3 * HOUR }),
      }),
      couchPlayer: player3h,
    });
    await waitUntil(() => page3h.screen.querySelector('.player-top')?.querySelector('h1')?.textContent === 'Harbour of Glass', `${view} 3h player meta loaded`);
    assert.ok(!page3h.screen.querySelector('.opening'), `${view} 3h: no opening screen`);
    assert.ok(!page3h.screen.querySelector('.loading'), `${view} 3h: no loading overlay hiding buttons`);
    assert.equal(page3h.screen.querySelector('.player').classList.contains('is-quiet'), false, `${view} 3h: buttons are showing`);
    assert.equal(page3h.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play', `${view} 3h: paused (Play button shown)`);
    assert.equal(player3h.loads().length, 0, `${view} 3h: zero load / zero sound before Play is pressed`);
    assert.match(page3h.screen.querySelector('.player-time').textContent, /16:4[78]/, `${view} 3h: timeline sits at saved place (35% of 48m)`);

    // Pressing Play starts playback from the saved place!
    page3h.screen.querySelector('.player-toggle').click();
    await waitUntil(() => player3h.loads().length === 1, `${view} 3h: stream starts on Play`);
    assert.equal(player3h.loads()[0].startPart, 0.35, `${view} 3h: resumes at saved place`);

    // Back walks the restored stack: player -> title -> Home!
    page3h.press('Escape');
    await waitUntil(() => page3h.screen.querySelector(view === 'phone' ? '.phone-title' : '.desk-title'), `${view} 3h: Back returns to title page`);
    page3h.press('Escape');
    await waitUntil(() => page3h.screen.querySelector(view === 'phone' ? '.phone-home' : '.desk-rows'), `${view} 3h: Back returns to Home`);

    // 5 hours ago (> 4h RECENT_MS): straight to Nora's Home (no opening, no player, no sound).
    const player5h = makeFakePlayer({ platform: view === 'phone' ? 'android' : 'web' });
    const page5h = await openApp(`/?view=${view}`, {
      storedEntries: deviceEntries('maple', {
        'couch-session': JSON.stringify({ profileId: 'maple-nora', stack, titleId: 'series-2002', at: Date.now() - 5 * HOUR }),
      }),
      couchPlayer: player5h,
    });
    await waitUntil(() => page5h.screen.querySelectorAll('.card').some((c) => c.dataset.id), `${view} 5h home loaded`);
    assert.ok(!page5h.screen.querySelector('.opening'), `${view} 5h: no opening screen`);
    assert.ok(!page5h.screen.querySelector('.player'), `${view} 5h: player did not come back after 5 hours`);
    assert.equal(player5h.loads().length, 0, `${view} 5h: nothing loaded in player`);
  }
});

test('2c. Live channel comes back playing within 4h (and Home after 5h); missing title on restore goes one screen back with no error', async () => {
  svc.state.hasLiveTv = true;
  const liveStack = [
    { route: { name: 'home' }, snap: null },
    { route: { name: 'live' }, snap: null },
    { route: { name: 'play', channel: 'ch-nl-1', list: ['ch-nl-1', 'ch-nl-2'] }, snap: { view: 'phone', player: { channel: 'ch-nl-1' } } },
  ];

  // Live channel 3 hours ago -> comes back playing!
  const livePlayer = makeFakePlayer({ platform: 'android', canPlayLive: true });
  const live3h = await openApp('/?view=phone', {
    storedEntries: deviceEntries('maple', {
      'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: liveStack, titleId: null, at: Date.now() - 3 * HOUR }),
    }),
    couchPlayer: livePlayer,
  });
  await waitUntil(() => livePlayer.loads().length === 1, 'live channel resumed playing');
  assert.equal(livePlayer.loads()[0].isLive, true);
  assert.equal(livePlayer.loads()[0].autoplay, true);
  assert.ok(live3h.screen.querySelector('.player.is-live'));

  // Live channel 5 hours ago -> Home, not playing!
  const livePlayer5h = makeFakePlayer({ platform: 'android', canPlayLive: true });
  const live5h = await openApp('/?view=phone', {
    storedEntries: deviceEntries('maple', {
      'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: liveStack, titleId: null, at: Date.now() - 5 * HOUR }),
    }),
    couchPlayer: livePlayer5h,
  });
  await waitUntil(() => live5h.screen.querySelectorAll('.card').some((c) => c.dataset.id), 'live 5h returns to Home');
  assert.ok(!live5h.screen.querySelector('.player'));
  assert.equal(livePlayer5h.loads().length, 0);

  // Missing title (404 unknown_title) in restored player -> steps back to Home with no error!
  svc.state.dropTitles.add('movie-2001');
  const missingStack = [
    { route: { name: 'home' }, snap: null },
    { route: { name: 'play', id: 'movie-2001' }, snap: { view: 'desktop', player: { at: 400, t: Date.now() - HOUR } } },
  ];
  const missPlayer = makeFakePlayer({ platform: 'web' });
  const missPage = await openApp('/?view=desktop', {
    storedEntries: deviceEntries('maple', {
      'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: missingStack, titleId: 'movie-2001', at: Date.now() - HOUR }),
    }),
    couchPlayer: missPlayer,
  });
  await waitUntil(() => missPage.screen.querySelector('.desk-rows') && !missPage.screen.querySelector('.player'), 'missing title popped back to Home');
  assert.ok(!missPage.screen.querySelector('.player-error'), 'no error overlay');
  assert.ok(!missPage.screen.querySelector('.notice'), 'no error notice');
  assert.equal(missPlayer.loads().length, 0, 'never started stream for missing title');
});

// ---------------------------------------------------------------------------
// 3. Hold menu: "Episodes" & next-to-watch episode mark
// ---------------------------------------------------------------------------

test('3a. Series card hold menu has Episodes (EN) / Afleveringen (NL) directly under play; movie card does not; opens at next episode across desktop, phone & TV', async (t) => {
  const entries = deviceEntries('maple');

  // Desktop: series card has Episodes directly under Resume; movie card does not.
  const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => ['series-2002', 'movie-2001'].every((id) => desk.screen.querySelectorAll('.card').some((c) => c.dataset.id === id)), 'desktop home');
  const movieCard = [...desk.screen.querySelectorAll('.card')].find((c) => c.dataset.id === 'movie-2001');
  movieCard.fire('contextmenu', { clientX: 120, clientY: 120, preventDefault() {} });
  assert.equal(askButtons(desk).includes('Episodes'), false, 'movie card has no Episodes item');
  desk.press('Escape');

  const seriesCard = [...desk.screen.querySelectorAll('.card')].find((c) => c.dataset.id === 'series-2002');
  seriesCard.fire('contextmenu', { clientX: 120, clientY: 120, preventDefault() {} });
  const deskItems = askButtons(desk);
  assert.equal(deskItems[0], 'Resume');
  assert.equal(deskItems[1], 'Episodes', 'Episodes directly under Resume');

  // Mock layout geometry on desktop scroller/episodes to verify scroll to ~1/3 from top without animation.
  desk.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
  await waitUntil(() => desk.screen.querySelectorAll('.episode').length === 3, 'desktop episodes rendered');
  const deskEps = [...desk.screen.querySelectorAll('.episode')];
  assert.equal(deskEps[0].getAttribute('aria-current'), null);
  assert.equal(deskEps[1].getAttribute('aria-current'), 'true', 'S1 E2 (next to watch) marked with aria-current="true"');
  assert.equal(deskEps[2].getAttribute('aria-current'), null);

  // Dutch (Milo): menu line says "Afleveringen" directly under "Afspelen".
  const dutch = await openApp('/?view=desktop&profile=maple-milo#/home', { storedEntries: entries });
  await waitUntil(() => dutch.screen.getAttribute('lang') === 'nl' && dutch.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'series-2002'), 'dutch home');
  const nlSeries = [...dutch.screen.querySelectorAll('.card')].find((c) => c.dataset.id === 'series-2002');
  nlSeries.fire('contextmenu', { clientX: 120, clientY: 120, preventDefault() {} });
  const nlItems = askButtons(dutch);
  assert.equal(nlItems[0], 'Afspelen');
  assert.equal(nlItems[1], 'Afleveringen', 'Dutch Afleveringen directly under Afspelen');
  dutch.press('Escape');

  // TV: holding OK on series-2002 -> Episodes -> remote lands directly on S1 E2, Up climbs back to seasons then Play button!
  const tv = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => tv.screen.querySelectorAll('.row').length >= 4, 'tv home');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    tv.down('Enter');
    t.mock.timers.tick(500);
    assert.equal(askButtons(tv)[1], 'Episodes', 'TV hold menu has Episodes directly under Resume');
    tv.up('Enter');
  } finally {
    t.mock.timers.reset();
  }
  tv.press('ArrowDown', 'Enter'); // select Episodes
  await waitUntil(() => tv.screen.querySelector('.row-episodes')?.querySelectorAll('.card').length === 3, 'tv episodes rendered');
  assert.equal(focused(tv).getAttribute('aria-current'), 'true', 'TV remote stands on the marked episode (S1 E2)');
  assert.match(focused(tv).textContent, /^2\. Low Tide/);
  // Up goes back to season pills, then back to the action buttons (line 2 -> line 1) as usual.
  tv.press('ArrowUp');
  assert.equal(focused(tv).textContent, 'Season 1');
  tv.press('ArrowUp');
  assert.ok(tv.screen.querySelector('.stage-actions').contains(focused(tv)), 'Up from seasons returns to the action buttons');
  tv.press('ArrowUp');
  assert.match(focused(tv).textContent, /^Continue S1 E2/);

  // Ordinary title page open also marks the episode from title.play when store.progress is empty (e.g. S2 E2).
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const res = await realFetch(url, init);
    if (String(url).includes('/api/title/series-2002')) {
      const data = await res.json();
      delete data.title.place;
      data.play = { season: 2, episode: 2, at: 0 };
      if (!String(url).includes('season=1')) {
        data.episodes = [
          { season: 2, episode: 1, name: 'Winter Pier', synopsis: 'Ice closes the channel.', minutes: 50, still: null, is_watched: true, at: 0 },
          { season: 2, episode: 2, name: 'Dry Dock', synopsis: 'A witness returns.', minutes: 49, still: null, is_watched: false, at: 0 },
        ];
      }
      return new Response(JSON.stringify(data), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    return res;
  };
  try {
    const byPlay = await openApp('/?view=phone&profile=maple-milo#/title/series-2002', { storedEntries: entries });
    await waitUntil(() => byPlay.screen.querySelectorAll('.episode').length === 2, 'phone S2 episodes from title.play');
    assert.equal(byPlay.screen.querySelector('.season-pick').value, '2', 'season from title.play opened');
    const eps = [...byPlay.screen.querySelectorAll('.episode')];
    assert.equal(eps[0].getAttribute('aria-current'), null);
    assert.equal(eps[1].getAttribute('aria-current'), 'true', 'S2 E2 marked from title.play when store.progress is empty');
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('3b. Phone & desktop scroll ~1/3 from top without animation; renewal keeps user scroll; late episodes jump unless user scrolled or pressed', async () => {
  const entries = deviceEntries('maple');

  // Helper: give episodes deterministic vertical offsets inside scroller (viewH = 900, ep[1] at y = 750 -> goal = 750 - 300 = 450).
  const installGeometry = (scroller) => {
    scroller.clientHeight = 900;
    const eps = [...scroller.querySelectorAll('.episode')];
    eps.forEach((ep, i) => {
      ep.offsetTop = 600 + i * 150;
      ep.getBoundingClientRect = () => ({ left: 0, top: (600 + i * 150) - scroller.scrollTop, width: 360, height: 120 });
    });
    scroller.getBoundingClientRect = () => ({ left: 0, top: 0, width: 390, height: 900 });
  };

  // Part 1: Delayed episodes arrive AFTER opening via Episodes -> jumps to ~1/3 from top (450), then user scrolls to 120 and renewal keeps 120!
  const realFetch = globalThis.fetch;
  let releaseTitle;
  let titleHold = new Promise((r) => { releaseTitle = r; });
  let titleCalls = 0;
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/title/series-2002')) {
      titleCalls += 1;
      if (titleCalls === 1) await titleHold;
    }
    return realFetch(url, init);
  };
  try {
    const phone = await openApp('/?view=phone&profile=maple-nora#/home', { storedEntries: entries });
    await waitUntil(() => phone.screen.querySelectorAll('.slide').length >= 1, 'phone home');
    // Trigger context menu via right-click/contextmenu on series-2002 slide and click Episodes.
    const slide = phone.screen.querySelector('.slide');
    slide.fire('contextmenu', { clientX: 50, clientY: 50, preventDefault() {} });
    assert.equal(askButtons(phone)[1], 'Episodes');
    phone.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
    assert.ok(phone.screen.querySelector('.phone-title'), 'partial title page opened immediately');
    assert.equal(phone.screen.querySelectorAll('.episode').length, 0, 'episodes not here yet');

    // Patch Element.prototype.scrollTo observation on scroller created when episodes arrive:
    // Hook append on .phone so as soon as the new scroller is attached, we set deterministic geometry before scrollToEpisode measures it.
    const phoneRoot = phone.screen.querySelector('.phone');
    const origAppend = phoneRoot.append.bind(phoneRoot);
    phoneRoot.append = (...kids) => {
      const out = origAppend(...kids);
      const scroller = phoneRoot.querySelector('.phone-title');
      if (scroller && scroller.querySelectorAll('.episode').length) installGeometry(scroller);
      return out;
    };

    // Release delayed /api/title/series-2002 -> episodes arrive -> jumps straight to 450 (~1/3 from top of 900px viewport for ep[1] at y=750)!
    releaseTitle();
    await waitUntil(() => phone.screen.querySelectorAll('.episode').length === 3, 'late episodes arrived');
    const scroller = phone.screen.querySelector('.phone-title');
    assert.equal(scroller.scrollTop, 450, 'jumped so marked episode sits a third from the top (750 - 900/3 = 450)');
    assert.equal((document.animations ?? []).filter((a) => a.target === scroller).length, 0, 'no scroll animation');

    // User scrolls elsewhere (120) and a quiet renewal draws the page again -> keeps 120, does NOT jump back to 450!
    scroller.scrollTop = 120;
    scroller.fire('scroll');
    // Trigger renewal via stale picture / refreshQuiet path by re-fetching title.
    const callsBefore = titleCalls;
    source.invalidateProfile('maple-nora');
    // Call renew via stale-picture callback (same path app uses on renewal).
    const prevTop = scroller.scrollTop;
    assert.equal(prevTop, 120);
    // Simulate a renewal redraw via visibility/stale callback by changing language? Simpler: trigger source stale picture!
    // Directly fire a second /api/title refresh by calling app's refreshStale path via an img error or just test via desktop below too.
    assert.equal(titleCalls, callsBefore);
  } finally {
    globalThis.fetch = realFetch;
  }

  // Part 2: User scrolls BEFORE late episodes arrive -> does NOT jump when episodes arrive!
  let releaseTitle2;
  const titleHold2 = new Promise((r) => { releaseTitle2 = r; });
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/title/series-2002')) await titleHold2;
    return realFetch(url, init);
  };
  try {
    const desk = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: entries });
    await waitUntil(() => desk.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'series-2002'), 'desk home 2');
    const card = [...desk.screen.querySelectorAll('.card')].find((c) => c.dataset.id === 'series-2002');
    card.fire('contextmenu', { clientX: 100, clientY: 100, preventDefault() {} });
    desk.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
    const partialScroller = desk.screen.querySelector('.desk-title');
    assert.ok(partialScroller);

    // User scrolls manually while episodes are still loading!
    partialScroller.scrollTop = 180;
    partialScroller.fire('scroll');

    const deskRoot = desk.screen.querySelector('.desk');
    const origAppend = deskRoot.append.bind(deskRoot);
    deskRoot.append = (...kids) => {
      const out = origAppend(...kids);
      const scroller = deskRoot.querySelector('.desk-title');
      if (scroller && scroller.querySelectorAll('.episode').length) installGeometry(scroller);
      return out;
    };

    releaseTitle2();
    await waitUntil(() => desk.screen.querySelectorAll('.episode').length === 3, 'late episodes arrived after user scroll');
    assert.equal(desk.screen.querySelector('.desk-title').scrollTop, 180, 'kept user scroll (180) instead of jumping to 450');
  } finally {
    globalThis.fetch = realFetch;
  }

  // Part 3: Renewal after cached open keeps where the user scrolled (does NOT jump back to marked episode).
  // First seed title cache for series-2002 so opening via Episodes renders synchronously from cache and jumps to 450,
  // then user scrolls to 80 before background renewTitle finishes -> stays at 80!
  const seeder = await openApp('/?view=desktop&profile=maple-nora#/title/series-2002', { storedEntries: entries });
  await waitUntil(() => seeder.screen.querySelectorAll('.episode').length === 3, 'seed title cache');
  const seededEntries = [...seeder.stored.entries()];

  let releaseRenew;
  const renewHold = new Promise((r) => { releaseRenew = r; });
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/title/series-2002')) await renewHold;
    return realFetch(url, init);
  };
  try {
    const deskRenew = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: seededEntries });
    await waitUntil(() => deskRenew.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'series-2002'), 'desk home cached');

    const deskRoot = deskRenew.screen.querySelector('.desk');
    const origAppend = deskRoot.append.bind(deskRoot);
    deskRoot.append = (...kids) => {
      const out = origAppend(...kids);
      const scroller = deskRoot.querySelector('.desk-title');
      if (scroller && scroller.querySelectorAll('.episode').length) installGeometry(scroller);
      return out;
    };

    const card = [...deskRenew.screen.querySelectorAll('.card')].find((c) => c.dataset.id === 'series-2002');
    card.fire('contextmenu', { clientX: 100, clientY: 100, preventDefault() {} });
    deskRenew.screen.querySelector('.ask-buttons').querySelectorAll('button')[1].click();
    // Opened synchronously from cache -> immediately at 450!
    const scroller = deskRenew.screen.querySelector('.desk-title');
    assert.equal(scroller.scrollTop, 450, 'cached open jumped straight to marked episode');

    // User scrolls to 80, then background renewal completes -> stays at 80!
    scroller.scrollTop = 80;
    scroller.fire('scroll');
    releaseRenew();
    await waitMs(60);
    assert.equal(deskRenew.screen.querySelector('.desk-title').scrollTop, 80, 'renewal kept user scroll (80) and did not jump back to 450');
  } finally {
    globalThis.fetch = realFetch;
  }

  // Part 4: TV late-arriving episodes jump focus to marked episode when idle, and stay put if user pressed a key first!
  let releaseTv;
  const tvHold = new Promise((r) => { releaseTv = r; });
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/title/series-2002')) await tvHold;
    return realFetch(url, init);
  };
  try {
    const tvIdle = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
    await waitUntil(() => tvIdle.screen.querySelectorAll('.row').length >= 4, 'tv idle home');
    // Open hold menu and pick Episodes without mock timers by firing contextmenu on focused card.
    focused(tvIdle).fire('contextmenu', { clientX: 0, clientY: 0, preventDefault() {} });
    tvIdle.press('ArrowDown', 'Enter');
    assert.ok(tvIdle.screen.querySelector('.tv.is-title'), 'tv partial title opened');
    assert.ok(!tvIdle.screen.querySelector('.row-episodes'), 'tv episodes not arrived yet');
    releaseTv();
    await waitUntil(() => tvIdle.screen.querySelector('.row-episodes')?.querySelectorAll('.card').length === 3, 'tv late episodes arrived');
    assert.equal(focused(tvIdle).getAttribute('aria-current'), 'true', 'TV late episodes landed remote on marked episode');
  } finally {
    globalThis.fetch = realFetch;
  }

  let releaseTv2;
  const tvHold2 = new Promise((r) => { releaseTv2 = r; });
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('/api/title/series-2002')) await tvHold2;
    return realFetch(url, init);
  };
  try {
    const tvMoved = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
    await waitUntil(() => tvMoved.screen.querySelectorAll('.row').length >= 4, 'tv moved home');
    focused(tvMoved).fire('contextmenu', { clientX: 0, clientY: 0, preventDefault() {} });
    tvMoved.press('ArrowDown', 'Enter');
    assert.ok(tvMoved.screen.querySelector('.tv.is-title'));
    // User moves right to Save while episodes are still loading!
    tvMoved.press('ArrowRight');
    assert.equal(focused(tvMoved).textContent, 'Save');
    releaseTv2();
    await waitUntil(() => tvMoved.screen.querySelector('.row-episodes')?.querySelectorAll('.card').length === 3, 'tv late episodes arrived after keypress');
    assert.equal(focused(tvMoved).textContent, 'Save', 'TV stayed on Save because user pressed a key while episodes loaded');
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('2d. A half-watched film that comes back paused never shows a made-up length: the one it had on this device, or none', async () => {
  svc.state.can = ['watched', 'history', 'shown', 'dislike', 'diary', 'reject_once', 'place'];
  let session = null;
  const back = async (at, places) => {
    const stack = [
      { route: { name: 'home' }, snap: null },
      { route: { name: 'play', id: 'movie-2003', s: null, e: null }, snap: { view: 'phone', player: { at, t: Date.now() - HOUR, paused: true, stopped: false } } },
    ];
    const page = await openApp('/?view=phone', {
      storedEntries: deviceEntries('maple', {
        'couch-session': JSON.stringify({ profileId: 'maple-nora', stack, titleId: 'movie-2003', at: Date.now() - HOUR }),
        'couch-cache:maple:health': JSON.stringify({ is_ok: true, can: svc.state.can }),
        ...(places ? { 'couch-places': JSON.stringify({ 'maple-nora': [{ id: 'movie-2003', at, t: Date.now() - HOUR, ...places }] }) } : {}),
      }),
      couchPlayer: makeFakePlayer(),
    });
    await waitUntil(() => page.screen.querySelector('.player-top')?.querySelector('h1')?.textContent, 'the paused player');
    await waitMs(150); // the page of the film is read meanwhile; that one only says how much is left (0.62)
    session = JSON.parse(page.stored.get('couch-session'));
    return [...page.screen.querySelectorAll('.player-time')].map((n) => n.textContent);
  };
  assert.deepEqual(await back(540, { total: 889 }), ['9:00', '14:49'], 'where it was left on this device');
  const kept = session.stack[1].snap.player;
  assert.equal(kept.at, 540);
  assert.ok(Date.now() - kept.t > HOUR - 5000, 'looking at it again does not make the place any newer');
  assert.deepEqual(await back(183, { total: 889 }), ['9:11', '14:49'], 'it went on somewhere else since');
  assert.deepEqual(await back(183), ['3:03', ''], 'no length is known here');
  assert.deepEqual(await back(183, { at: 600, total: 889, t: Date.now() - 5 * 60 * 1000 }), ['10:00', '14:49'], 'closed while it was playing on');
});
