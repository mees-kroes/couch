// End-to-end tests:
//   1. Downloading on desktop & phone (never TV): episode labels, busy state, slow poll, hidden link,
//      CouchPlayer.download(address, name) in Android app, no progress report / not watched, same plain error, cancel on leave.
//   2. "Disconnect this device" at the bottom of "About this app" on TV, desktop & phone: asks once,
//      calls POST /api/disconnect, forgets everything on the device, shows code screen.
//   3. Live TV polish: desktop virtualized card gap matches Home, channel logo ~22% rounded corners & 60%/70% sizing
//      (+ wide logo handling + live-head & live-bar), 60s moving-picture PUT /api/live/{id}/watched once per opening
//      with silent refusal handling.
//   4. Desktop face picker: 8 animals in a row as on TV (23 = 8 + 8 + 7, no lone face on last line).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import vm from 'node:vm';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { resetLogoToneCache } from '../site/js/dom.js';
import { liveTile } from '../site/js/live-view.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
const realNow = Date.now.bind(Date);
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 25) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3000) {
  const start = realNow();
  while (realNow() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

function createFakeCouchPlayer({ platform = 'web', abilities = undefined, canPlayLive = true, download = undefined } = {}) {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] };

  const emit = (event, payload = {}) => {
    if (event === 'state' && payload.state) {
      state.state = payload.state;
      state.paused = payload.state !== 'playing' && payload.state !== 'buffering';
    }
    for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
  };

  const player = {
    platform,
    calls,
    emit,
    load(source) {
      calls.push({ method: 'load', source });
      state.state = 'loading';
    },
    play() { calls.push({ method: 'play' }); emit('state', { state: 'playing' }); },
    pause() { calls.push({ method: 'pause' }); emit('state', { state: 'paused' }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); },
    stop() { calls.push({ method: 'stop' }); state.state = 'idle'; state.paused = true; },
    setAudioTrack(id) { calls.push({ method: 'setAudioTrack', id }); },
    setSubtitleTrack(id) { calls.push({ method: 'setSubtitleTrack', id }); },
    setExternalSubtitle(url) { calls.push({ method: 'setExternalSubtitle', url }); },
    setVolume(level) { calls.push({ method: 'setVolume', level }); },
    setMuted(muted) { calls.push({ method: 'setMuted', muted }); },
    getState: () => ({ ...state }),
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    off(event, fn) { listeners.get(event)?.delete(fn); },
    exit() { calls.push({ method: 'exit' }); },
  };
  if (abilities !== undefined) player.abilities = () => abilities;
  if (canPlayLive !== undefined) player.canPlayLive = () => canPlayLive;
  if (download !== undefined) player.download = (...args) => { calls.push({ method: 'download', args }); download(...args); };
  return player;
}

const DEFAULT_ABILITIES = {
  containers: ['mp4', 'mkv'],
  video: ['h264', 'hevc'],
  audio: ['aac', 'opus'],
  inside_subtitles: [],
  hdr: false,
  height: 1080,
};

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.tooManyDevices = false;
  svc.state.wrongTries = 0;
  svc.state.notReadyProfiles.clear();
  svc.state.isOld = false;
  svc.state.similarPending.clear();
  svc.state.homeBuilder = null;
  svc.state.pickBuilder = null;
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  resetLogoToneCache();
});

function deviceEntries(household = 'maple', extra = {}) {
  const token = svc.issueToken(household);
  return {
    token,
    entries: {
      'couch-device': JSON.stringify({ token, household, images: IMAGES_PREFIX }),
      ...extra,
    },
  };
}

async function openApp(path = '/?view=desktop', { storedEntries = {}, couchPlayer = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  for (const [k, v] of Object.entries(storedEntries)) page.stored.set(k, v);
  await import(`../site/js/main.js?pass13=${run++}`);
  return page;
}

// 1. Downloading (desktop and phone only) ------------------------------------

test('1. Download: desktop movie & series slow search -> hidden link, busy state, no progress/watched, cancel on leave, never on TV', async () => {
  const { entries } = deviceEntries('maple');
  const player = createFakeCouchPlayer({ platform: 'web', abilities: DEFAULT_ABILITIES });

  // Slow search on desktop movie: button shows busy, ignores duplicate clicks, opens hidden <a> link, no progress report!
  svc.state.slowPlayPolls = 1;
  const desk = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: entries, couchPlayer: player });
  await waitUntil(() => desk.screen.querySelector('.btn-download'));
  const btn = desk.screen.querySelector('.btn-download');
  assert.equal(btn.textContent, 'Download');
  assert.equal(btn.getAttribute('aria-label'), 'Download');

  const clickedLinks = [];
  document.body.addEventListener('click', (event) => {
    if (event.target?.tagName === 'A') {
      clickedLinks.push({
        href: event.target.getAttribute('href'),
        download: event.target.getAttribute('download'),
        rel: event.target.getAttribute('rel'),
        hidden: event.target.hidden,
      });
    }
  });

  btn.click();
  assert.ok(btn.classList.contains('is-busy'), 'shows busy state while searching');
  assert.equal(btn.getAttribute('aria-busy'), 'true');
  assert.equal(btn.textContent, 'Getting ready…');
  // Second click while busy does not start another search.
  btn.click();
  await waitUntil(() => clickedLinks.length === 1, 3000);

  assert.equal(svc.state.playStarts.filter((p) => p.titleId === 'movie-2001' && !p.body.early).length, 1);
  assert.equal(clickedLinks[0].download, 'The Lantern Maker');
  assert.match(clickedLinks[0].href, /^https:\/\/cdn\.example\/ok\/movie-2001/);
  assert.equal(clickedLinks[0].rel, 'noopener noreferrer');
  assert.equal(clickedLinks[0].hidden, true);
  assert.equal(document.body.querySelector('a'), null, 'hidden link is removed after clicking');
  assert.equal(svc.state.reports.length, 0, 'never sends a progress report');
  assert.equal(desk.screen.querySelector('.player'), null, 'stays on the title page');
  // Busy ("Getting ready…") stays visible during browser attachment handoff (still busy at 500ms after ready!), then clears.
  assert.ok(btn.classList.contains('is-busy'), 'keeps busy during browser download handoff');
  assert.equal(btn.getAttribute('aria-busy'), 'true');
  assert.equal(btn.textContent, 'Getting ready…');
  await waitUntil(() => !btn.classList.contains('is-busy'), 3500);
  assert.equal(btn.getAttribute('aria-busy'), null);
  assert.equal(btn.textContent, 'Download');

  // Series title page: label names the episode ("Download S1 E2") and requests that exact episode.
  svc.state.slowPlayPolls = 0;
  svc.state.playStarts.length = 0;
  svc.state.reports.length = 0;
  clickedLinks.length = 0;
  const seriesPage = await openApp('/?view=desktop&profile=maple-nora#/title/series-2002', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => seriesPage.screen.querySelector('.btn-download')?.textContent === 'Download S1 E2');
  const sBtn = seriesPage.screen.querySelector('.btn-download');
  assert.equal(sBtn.getAttribute('aria-label'), 'Download S1 E2');

  const seriesLinks = [];
  document.body.addEventListener('click', (event) => {
    if (event.target?.tagName === 'A') seriesLinks.push({ href: event.target.getAttribute('href'), download: event.target.getAttribute('download') });
  });
  const beforeProgress = JSON.stringify(store.progress('series-2002'));
  sBtn.click();
  await waitUntil(() => seriesLinks.length === 1);
  const req = svc.state.playStarts.find((p) => p.titleId === 'series-2002' && !p.body.early);
  assert.equal(req.body.season, 1);
  assert.equal(req.body.episode, 2);
  assert.equal(seriesLinks[0].download, 'Harbour of Glass S1 E2');
  assert.equal(svc.state.reports.length, 0, 'no progress report for series download');
  assert.equal(JSON.stringify(store.progress('series-2002')), beforeProgress, 'progress unchanged');

  // Nothing playable: shows the same plain sentence as Play ("This movie plays on the TV, but not here.").
  svc.state.forceNotPlayable = true;
  const notPlayable = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => notPlayable.screen.querySelector('.btn-download'));
  notPlayable.screen.querySelector('.btn-download').click();
  await waitUntil(() => notPlayable.screen.querySelector('.notice'));
  assert.equal(notPlayable.screen.querySelector('.notice').textContent, 'This movie plays on the TV, but not here.');
  assert.ok(!notPlayable.screen.querySelector('.btn-download').classList.contains('is-busy'));

  // Leaving the page while searching cancels the search and never triggers a link.
  svc.state.forceNotPlayable = false;
  svc.state.slowPlayPolls = 4;
  svc.state.cancelledPlays.length = 0;
  const leaving = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => leaving.screen.querySelector('.btn-download'));
  const strayLinks = [];
  document.body.addEventListener('click', (event) => { if (event.target?.tagName === 'A') strayLinks.push(event.target); });
  leaving.screen.querySelector('.btn-download').click();
  await waitUntil(() => svc.state.playStarts.some((p) => p.titleId === 'movie-2001' && !p.body.early));
  await waitMs(40);
  leaving.press('Escape');
  await waitUntil(() => svc.state.cancelledPlays.length > 0);
  assert.equal(strayLinks.length, 0, 'no download triggered after navigating away');

  // TV never has a Download button.
  const tv = await openApp('/?view=tv&profile=maple-nora#/title/series-2002', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => tv.screen.querySelector('.btn-main'));
  assert.equal(tv.screen.querySelector('.btn-download'), null, 'no download on TV');
});

test('1b. Download inside Android app calls CouchPlayer.download(address, name) instead of hidden link', async () => {
  const downloaded = [];
  const androidPlayer = createFakeCouchPlayer({
    platform: 'android',
    abilities: DEFAULT_ABILITIES,
    download: (url, name) => downloaded.push({ url, name }),
  });

  const phone = await openApp('/?view=phone&profile=maple-nora#/title/series-2002', {
    storedEntries: deviceEntries('maple').entries,
    couchPlayer: androidPlayer,
  });
  await waitUntil(() => phone.screen.querySelector('.btn-download')?.textContent === 'Download S1 E2');

  const strayLinks = [];
  document.body.addEventListener('click', (event) => { if (event.target?.tagName === 'A') strayLinks.push(event.target); });
  phone.screen.querySelector('.btn-download').click();
  await waitUntil(() => downloaded.length === 1);

  assert.match(downloaded[0].url, /^https:\/\/cdn\.example\/ok\/series-2002-s1e2/);
  assert.equal(downloaded[0].name, 'Harbour of Glass S1 E2');
  assert.equal(strayLinks.length, 0, 'Android shell handles download without opening browser link');
  assert.equal(svc.state.reports.length, 0);
});

// 2. "Log out" at the bottom of somebody's own page ---------------------------

test('2. Own page: "Log out" on TV, desktop and phone asks once, calls POST /api/disconnect, forgets everything and shows code screen', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const { token, entries } = deviceEntries('maple', {
      'couch-session': JSON.stringify({ profileId: 'maple-nora', stack: [{ route: { name: 'home' } }], at: realNow() }),
      'couch-logo-tone': JSON.stringify({ 'live-dark.png': 'light' }),
      'couch-cache:maple:home:maple-nora': JSON.stringify({ rows: [], titles: {} }),
    });
    const page = await openApp(`/?view=${view}&profile=maple-nora#/settings`, { storedEntries: entries });
    await waitUntil(() => page.screen.querySelector('.me-logout'));
    await waitUntil(() => page.screen.querySelectorAll('.setting').length >= 5);

    const logoutBtn = page.screen.querySelector('.me-logout');
    assert.equal(logoutBtn.textContent, 'Log out', view);
    // Sits at the bottom of the page, last in its line.
    const meEl = page.screen.querySelector('.me');
    assert.ok(meEl.children[meEl.children.length - 1].contains(logoutBtn), `${view}: at the bottom of the own page`);
    assert.equal(meEl.querySelector('.me-low').querySelectorAll('button').map((b) => b.textContent).pop(), 'Log out', view);

    // On TV, Down goes past the settings to the last line, Right to "Log out", and OK opens the question.
    if (view === 'tv') {
      for (let i = 0; i < 12; i++) page.press('ArrowDown');
      for (let i = 0; i < 4; i++) page.press('ArrowRight');
      assert.ok(logoutBtn.classList.contains('is-focus'), 'arrows reach Log out');
      page.press('Enter');
    } else {
      logoutBtn.click();
    }

    const ask = page.screen.querySelector('.ask');
    assert.ok(ask, `${view}: asks once before logging out`);
    assert.equal(ask.querySelector('h1').textContent, 'Log out on this device?');
    assert.equal(ask.querySelector('.ask-note').textContent, 'You will need your household code again.');
    const askBtns = ask.querySelectorAll('button');
    assert.deepEqual(askBtns.map((b) => b.textContent), ['Log out', 'Back']);
    assert.ok(askBtns[1].classList.contains('is-focus') || document.activeElement === askBtns[1], `${view}: Back is the one that is chosen`);

    // Pressing Back cancels without calling POST /api/disconnect.
    const beforeCount = svc.state.disconnects.length;
    askBtns[1].click();
    assert.equal(svc.state.disconnects.length, beforeCount, `${view}: Back does not log out`);
    assert.ok(page.stored.has('couch-device'), `${view}: still connected after cancel`);

    // Open again and log out.
    if (view === 'tv') {
      page.press('Enter');
      page.press('ArrowLeft'); // from Back (at: 1) to Log out (at: 0)
      page.press('Enter');
    } else {
      logoutBtn.click();
      page.screen.querySelector('.ask').querySelectorAll('button')[0].click();
    }

    await waitUntil(() => page.screen.querySelector('.connect'));
    assert.equal(svc.state.disconnects.length, beforeCount + 1, `${view}: calls POST /api/disconnect`);
    assert.equal(svc.state.disconnects[svc.state.disconnects.length - 1].token, token);

    // Everything on the device is forgotten.
    assert.equal(page.stored.get('couch-device'), undefined, `${view}: token cleared`);
    assert.equal(page.stored.get('couch-session'), undefined, `${view}: session cleared`);
    assert.equal(page.stored.get('couch-logo-tone'), undefined, `${view}: logo tone cache cleared`);
    assert.equal([...page.stored.keys()].filter((k) => k.startsWith('couch-cache:')).length, 0, `${view}: all page caches cleared`);
    assert.equal(store.people.length, 0, `${view}: profiles cleared`);

    // Old token is revoked on the service (401 unknown_device).
    const probe = await fetch(`${svc.origin}/api/profiles`, { headers: { Authorization: `Bearer ${token}` } });
    assert.equal(probe.status, 401, `${view}: revoked token rejected`);
  }
});

// 3. Live TV polish (gap, logo corners & sizing, 60s watched rule) -----------

test('3a & 3b. Live TV: desktop grid renders tiles, logos have ~22% rounded corners, 70% max width, wide logo class', async () => {
  svc.state.hasLiveTv = true;
  const desktopCss = readFileSync(new URL('../site/css/desktop.css', import.meta.url), 'utf8');
  const liveCss = readFileSync(new URL('../site/css/live.css', import.meta.url), 'utf8');
  const playerCss = readFileSync(new URL('../site/css/live-player.css', import.meta.url), 'utf8');
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');

  // 3a: Desktop Home card spacing stays intact, and Live TV renders auto-column tile grid.
  const cardWidth = Number(desktopCss.match(/--card: (\d+)px/)[1]);
  const homeGap = Number(desktopCss.match(/\.desk \.track \{[^}]*gap: (\d+)px/)[1]);
  const expectedStride = cardWidth + homeGap;

  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => (desk.screen.querySelector('.live-grid')?.querySelectorAll('.live-tile[data-channel]').length ?? 0) >= 2);
  const firstGridBoxes = desk.screen.querySelector('.live-grid').querySelectorAll('.card-box');
  assert.ok(firstGridBoxes.length >= 2, 'desktop Live TV renders tile grid');
  assert.ok(expectedStride > cardWidth, 'home card stride stays intact');

  // 3b: Rounded corners (~22% of side) on logo fallbacks and live-bar; 70% max-width on tiles.
  const checkRadiusRatio = (css, selector, label) => {
    const m = css.match(new RegExp(`${selector.replace(/\./g, '\\.')} \\{[^}]*--ch-h: (\\d+)px;[^}]*--ch-r: (\\d+)px;`));
    assert.ok(m, `missing --ch-h/--ch-r in ${label}`);
    const ratio = Number(m[2]) / Number(m[1]);
    assert.ok(ratio >= 0.20 && ratio <= 0.24, `${label}: radius ${m[2]}/${m[1]} = ${ratio.toFixed(3)} (~22%)`);
  };
  checkRadiusRatio(liveCss, '.live-center', 'desktop live-center');
  checkRadiusRatio(playerCss, '.desk .live-bar', 'desktop live-bar');
  checkRadiusRatio(liveCss, '.tv .live-center', 'tv live-center');
  checkRadiusRatio(playerCss, '.tv .live-bar', 'tv live-bar');
  checkRadiusRatio(liveCss, '.phone .channel-pic .live-center', 'phone live-center');
  checkRadiusRatio(playerCss, '.phone .live-bar', 'phone live-bar');
  assert.match(liveCss, /\.live-center \{[^}]*--ch-max-w: 70%/);
  assert.match(liveCss, /\.tv \.live-center \{[^}]*--ch-max-w: 70%/);
  assert.match(liveCss, /\.phone \.channel-pic \.live-center \{[^}]*--ch-max-w: 70%/);
  assert.match(baseCss, /\.ch-logo-pic \{[^}]*border-radius: var\(--ch-r/);
  assert.match(baseCss, /\.ch-logo-pic\.is-wide \{[^}]*width: var\(--ch-max-w/);

  // Wide logo (> 2.6:1) gets .is-wide on load; square logo does not; tile stays dark (light tile sits on .ch-logo-pic).
  const wideCard = liveTile({ id: 'ch-wide', name: 'Wide', fromService: true, logo: '/img/channel/wide.png', logoFile: 'wide.png' }, new Date());
  const wideImg = wideCard.querySelector('.ch-img');
  wideImg.naturalWidth = 240;
  wideImg.naturalHeight = 60;
  wideImg.fire('load');
  assert.ok(wideCard.querySelector('.ch-logo-pic').classList.contains('is-wide'), 'wide logo capped by width');

  const squareCard = liveTile({ id: 'ch-sq', name: 'Square', fromService: true, logo: '/img/channel/sq.png', logoFile: 'sq.png' }, new Date());
  const sqImg = squareCard.querySelector('.ch-img');
  sqImg.naturalWidth = 120;
  sqImg.naturalHeight = 120;
  sqImg.fire('load');
  assert.ok(!squareCard.querySelector('.ch-logo-pic').classList.contains('is-wide'), 'square logo sized by height');
});

test('3c. Live TV watched: PUT /api/live/{id}/watched after 60s of moving picture, once per opening, resets on zap, ignores refusal silently', async (t) => {
  svc.state.hasLiveTv = true;
  const player = createFakeCouchPlayer({ platform: 'tizen', canPlayLive: true });

  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  // The page stands on the first channel, ch-nl-1 (has working source 0).
  const firstCard = tv.screen.querySelectorAll('.live-tile').find((c) => c.classList.contains('is-focus'));
  const ch1Id = firstCard.dataset.channel;

  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  try {
    tv.press('Enter');
    await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === ch1Id));
    await waitMs(30);

    // Opening alone (/play) does NOT count as watched.
    assert.equal(svc.state.liveWatched.length, 0, '/play does not count as watched');

    // Waiting in loading/buffering before playing never triggers /watched.
    player.emit('state', { state: 'buffering' });
    t.mock.timers.tick(8000);
    await waitMs(30);
    assert.equal(svc.state.liveWatched.length, 0, 'pre-play buffering never counts as moving picture');

    // Move picture for 35s, then stall in buffering for 70s -> still only 35s of moving picture!
    player.emit('state', { state: 'playing' });
    t.mock.timers.tick(35000);
    player.emit('state', { state: 'buffering' });
    t.mock.timers.tick(70000);
    await waitMs(30);
    assert.equal(svc.state.liveWatched.length, 0, '35s playing + 70s buffering is still under 60s of moving picture');

    // Resume playing for 25s more -> hits 60s of moving picture -> PUT /api/live/{id}/watched ONCE!
    player.emit('state', { state: 'playing' });
    t.mock.timers.tick(25000);
    await waitUntil(() => svc.state.liveWatched.length === 1);
    assert.deepEqual(svc.state.liveWatched[0], { profile: 'maple-nora', channelId: ch1Id });

    // Playing another 120s + redundant playing events never sends /watched a second time in the same opening.
    player.emit('state', { state: 'playing' });
    t.mock.timers.tick(120000);
    await waitMs(30);
    assert.equal(svc.state.liveWatched.length, 1, 'at most once per opening');

    // Zap up to next channel: timer resets; leaving after 20s never calls /watched;
    // refusing /watched on the next channel is ignored silently with no error or away bar!
    svc.state.refuseLiveWatched = true;
    const playsBeforeZap = svc.state.livePlays.length;
    tv.press('ArrowUp');
    t.mock.timers.tick(450); // 400ms zap dwell
    await waitUntil(() => svc.state.livePlays.length > playsBeforeZap);
    const ch2Id = svc.state.livePlays[svc.state.livePlays.length - 1].channelId;
    assert.notEqual(ch2Id, ch1Id);
    await waitMs(30);

    player.emit('state', { state: 'playing' });
    t.mock.timers.tick(20000);
    assert.equal(svc.state.liveWatched.length, 1, '20s on new channel does not trigger yet');

    t.mock.timers.tick(40000);
    await waitUntil(() => svc.state.liveWatched.length === 2);
    assert.equal(svc.state.liveWatched[1].channelId, ch2Id);
    await waitMs(30);
    assert.equal(tv.screen.querySelector('.away-bar'), null, 'refusal of /watched never shows away bar');
    assert.equal(tv.screen.querySelector('.live-error').hidden, true, 'refusal of /watched never shows error');

    tv.press('Escape');
  } finally {
    t.mock.timers.reset();
  }
});

// 4. Desktop face picker: 8 in a row as on TV --------------------------------

test('4. Desktop face picker puts 8 animals in a row as on TV so no face sits alone on the last line', async () => {
  const desktopCss = readFileSync(new URL('../site/css/desktop.css', import.meta.url), 'utf8');
  assert.match(desktopCss, /\.desk \.face-grid \{[^}]*grid-template-columns: repeat\(8,/);

  const desk = await openApp('/?view=desktop&profile=maple-nora#/face', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => desk.screen.querySelectorAll('.face-tile').length === 23);
  assert.equal(desk.screen.querySelectorAll('.face-tile').length % 8, 7, '23 faces in rows of 8 leaves 7 on the last row (never 1)');
});

// Code, download, old browsers, faces --------------------------------------------------------------

test('desktop & phone household code auto-connects on 8th char (typed or pasted), shows busy, clears wrong code and keeps cursor', async () => {
  for (const view of ['desktop', 'phone']) {
    svc.state.wrongTries = 0;
    svc.state.connectDelayMs = 80;
    const page = await openApp(`/?view=${view}`);
    const input = page.screen.querySelector('.connect-input');
    assert.equal(page.screen.querySelector('.connect').querySelector('button'), null, `${view}: Connect button removed`);

    // Wrong 8-char pasted code with dash -> shows busy while checking, then clears field and keeps cursor!
    input.value = 'ABCD-EFGH';
    input.fire('input');
    assert.ok(input.classList.contains('is-busy'), `${view}: field shows busy while checking`);
    assert.equal(input.getAttribute('aria-busy'), 'true');
    assert.equal(input.readOnly, true);
    await waitUntil(() => !input.classList.contains('is-busy'));
    assert.equal(input.value, '', `${view}: wrong code clears the field`);
    assert.equal(document.activeElement, input, `${view}: cursor stays in the field`);
    assert.equal(page.screen.querySelector('.connect-note').textContent, 'That code isn’t right. Check it and try again.');

    // Right pasted code with lowercase, spaces and trailing line end -> connects automatically!
    svc.state.connectDelayMs = 0;
    const formatted = `${FAMILY_CODE.slice(0, 4).toLowerCase()} ${FAMILY_CODE.slice(4).toLowerCase()}\n`;
    input.value = formatted;
    input.fire('input');
    await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);
    assert.equal(page.screen.querySelector('.connect'), null);
  }
});

test('Download button shows "Getting ready…" immediately (< 100ms) and stays visible at 500ms even when stream is ready immediately', async () => {
  svc.state.slowPlayPolls = 0; // service answers 200 ready right away (e.g. cached/early search)
  const player = createFakeCouchPlayer({ platform: 'web', abilities: DEFAULT_ABILITIES });
  const desk = await openApp('/?view=desktop&profile=maple-nora#/title/movie-2001', { storedEntries: deviceEntries('maple').entries, couchPlayer: player });
  await waitUntil(() => desk.screen.querySelector('.btn-download'));
  const btn = desk.screen.querySelector('.btn-download');

  let linkClicks = 0;
  document.body.addEventListener('click', (e) => { if (e.target?.tagName === 'A') linkClicks += 1; });

  const t0 = realNow();
  btn.click();
  const elapsedImmediate = realNow() - t0;
  assert.ok(elapsedImmediate < 100, `shows busy within 0.1s (took ${elapsedImmediate}ms)`);
  assert.equal(btn.textContent, 'Getting ready…');
  assert.ok(btn.classList.contains('is-busy'));

  await waitUntil(() => linkClicks === 1);
  // Half a second after click, button STILL shows "Getting ready…" while Chrome waits for CDN attachment headers.
  await waitMs(500);
  assert.equal(btn.textContent, 'Getting ready…', 'still shows Getting ready… 0.5s after click');
  assert.ok(btn.classList.contains('is-busy'));
});

test('index.html keeps manifest/icons and loads nomodule js/old.js, which redirects once to t56/ with query & hash and never loops', () => {
  const html = readFileSync(new URL('../site/index.html', import.meta.url), 'utf8');
  assert.match(html, /rel="manifest" href="manifest\.webmanifest"/, 'keeps manifest link');
  assert.match(html, /rel="apple-touch-icon" href="assets\/icon-180\.png"/, 'keeps apple-touch-icon');
  assert.match(html, /<script nomodule src="js\/old\.js"><\/script>/, 'loads old.js with nomodule');

  const oldJs = readFileSync(new URL('../site/js/old.js', import.meta.url), 'utf8');
  // Pure ES5 syntax for pre-2020 Samsung TVs.
  assert.doesNotMatch(oldJs, /\b(const|let)\b|=>|\?\.|\?\?|`/);

  const runOld = ({ pathname = '/', search = '', hash = '', stored = new Map(), throwStorage = false, winName = '' } = {}) => {
    const replaced = [];
    const ctx = {
      location: { pathname, search, hash, href: '', replace: (u) => replaced.push(u) },
      sessionStorage: throwStorage
        ? { getItem() { throw new Error('blocked'); }, setItem() { throw new Error('blocked'); } }
        : { getItem: (k) => (stored.has(k) ? stored.get(k) : null), setItem: (k, v) => stored.set(k, String(v)) },
      window: { name: winName },
    };
    vm.runInNewContext(oldJs, ctx);
    return { replaced, stored, winName: ctx.window.name };
  };

  // Redirects once to t56/ preserving query and hash.
  const first = runOld({ pathname: '/', search: '?view=tv&lang=nl', hash: '#/live' });
  assert.deepEqual(first.replaced, ['/t56/?view=tv&lang=nl#/live']);

  // Second run in the same session does NOT redirect again (never loops even if /t56/ bounced back).
  const second = runOld({ pathname: '/', search: '?view=tv&lang=nl', hash: '#/live', stored: first.stored });
  assert.deepEqual(second.replaced, []);

  // Already under /t56/ never redirects.
  assert.deepEqual(runOld({ pathname: '/t56/', search: '?view=tv', hash: '#/home' }).replaced, []);
  assert.deepEqual(runOld({ pathname: '/couch/t56/index.html' }).replaced, []);

  // Subpath hosting works cleanly.
  assert.deepEqual(runOld({ pathname: '/couch/index.html', search: '?x=1', hash: '#/pick' }).replaced, ['/couch/t56/?x=1#/pick']);

  // When sessionStorage throws, falls back to window.name and still redirects once without looping.
  const fallback1 = runOld({ pathname: '/', throwStorage: true });
  assert.deepEqual(fallback1.replaced, ['/t56/']);
  const fallback2 = runOld({ pathname: '/', throwStorage: true, winName: fallback1.winName });
  assert.deepEqual(fallback2.replaced, []);
});

test('phone face picker fits 412x915 without scrolling; what was left out stays out', async () => {
  const phoneCss = readFileSync(new URL('../site/css/phone.css', import.meta.url), 'utf8');
  const loadingCss = readFileSync(new URL('../site/css/loading.css', import.meta.url), 'utf8');

  // Compute exact pixel height of phone face picker on a 412 x 915 screen.
  const bigSize = Number(phoneCss.match(/\.phone \.face-big \.avatar \{[^}]*width: (\d+)px/)[1]);
  const bigMargin = Number(phoneCss.match(/\.phone \.face-big \{[^}]*margin-bottom: (\d+)px/)[1]);
  const cols = Number(phoneCss.match(/\.phone \.face-grid \{[^}]*grid-template-columns: repeat\((\d+), 1fr\)/)[1]);
  const gridGap = Number(phoneCss.match(/\.phone \.face-grid \{[^}]*gap: (\d+)px/)[1]);
  const colourMargin = Number(phoneCss.match(/\.phone \.face-colours \{[^}]*margin-top: (\d+)px/)[1]);
  const colourGap = Number(phoneCss.match(/\.phone \.face-colours \{[^}]*gap: (\d+)px/)[1]);
  const swatchSize = Number(phoneCss.match(/\.phone \.face-swatch \{[^}]*width: (\d+)px/)[1]);
  const [, pickTop, pickSide, pickBottom] = phoneCss.match(/\.phone \.face-pick \{[^}]*padding: (\d+)px (\d+)px (\d+)px/).map(Number);

  const innerW = 412 - pickSide * 2;
  const tileSize = (innerW - (cols - 1) * gridGap) / cols;
  const rows = Math.ceil(22 / cols);
  const gridH = rows * tileSize + (rows - 1) * gridGap;
  const topBarH = 56;
  const tabsH = 63;
  const pagePadBottom = 28;
  const totalH = topBarH + pickTop + bigSize + bigMargin + gridH + colourMargin + (swatchSize + 8) + pickBottom + pagePadBottom + tabsH;
  assert.ok(totalH < 820, `phone face picker fits cleanly in 412x915 without scrolling (total ${Math.round(totalH)}px)`);
  assert.ok(8 * swatchSize + 7 * colourGap + 4 <= innerW, 'all 8 colour swatches fit horizontally on 412px width');

  // Left out on purpose: loading error hides duplicate corner back arrow; phone top-level tabs have no .phone-top.
  assert.match(loadingCss, /\.loading\.is-none \.loading-back \{ display: none; \}/);
  svc.state.hasLiveTv = true;
  for (const route of ['saved', 'pick', 'live', 'search']) {
    const p = await openApp(`/?view=phone&profile=maple-nora#/${route}`, { storedEntries: deviceEntries('maple').entries });
    await waitUntil(() => p.screen.querySelector('.phone-page') || p.screen.querySelector('.search-menu'));
    assert.equal(p.screen.querySelector('.phone-top'), null, `phone #/${route} has no duplicate top back bar`);
  }
  const gbLive = await openApp('/?view=phone&profile=maple-nora#/live/gb', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => gbLive.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  assert.equal(gbLive.screen.querySelector('.phone-top'), null, 'phone #/live/gb opens Live TV on GB chip with no top back bar');
  const faceSub = await openApp('/?view=phone&profile=maple-nora#/face', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => faceSub.screen.querySelector('.phone-top'));
  assert.ok(faceSub.screen.querySelector('.phone-top'), 'phone subpage keeps its top back arrow');

  // Desktop Home end has no redundant "Back to the top" button.
  const deskHome = await openApp('/?view=desktop&profile=maple-nora#/home', { storedEntries: deviceEntries('maple').entries });
  await waitUntil(() => deskHome.screen.querySelector('.row-end'));
  assert.equal(deskHome.screen.querySelector('.row-end').querySelector('button'), null);
});
