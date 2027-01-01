// End-to-end tests for Round 3:
//   A: 23 profile faces, Picture Editor (#/face), deterministic household defaults, service persistence
//   B: Real Live TV (380 channels, logo tone detection, virtualization, clock + 5m refresh, CouchPlayer playback,
//      10s source fallback, stop-before-open, row-scoped zapping + 400 ms dwell, browser HLS check, Search "On TV now")
//   C: The 4 user repairs + overflow: clip, subtitle 429/503 single-flight retry, file-switch backdrop & hidden words,
//      2-line card names, 404 card fallback to letters, stale-cache quiet refresh after service updates.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { judgeLogoTone, logoToneOf, resetLogoToneCache } from '../site/js/dom.js';
import { ANIMALS, FACE_COLOURS, HABITS, assignHouseholdFaces, colourHex } from '../site/js/face.js';
import { nowNext } from '../site/js/library.js';
import { forgetLines, forgetMine } from '../site/js/live-data.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 25) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeoutMs = 3000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

function createFakeCouchPlayer({ platform = 'tizen', abilities = undefined, canPlayLive = undefined, autoPlay = false } = {}) {
  const listeners = new Map();
  const calls = [];
  const state = { state: 'idle', currentTime: 0, duration: 0, paused: true, audioTracks: [], subtitleTracks: [] };

  const emit = (event, payload = {}) => {
    if (event === 'state' && payload.state) {
      state.state = payload.state;
      state.paused = payload.state !== 'playing' && payload.state !== 'buffering';
    } else if (event === 'time') {
      if (typeof payload.currentTime === 'number') state.currentTime = payload.currentTime;
      if (typeof payload.duration === 'number') state.duration = payload.duration;
    } else if (event === 'tracks') {
      if (Array.isArray(payload.audio)) state.audioTracks = payload.audio;
      if (Array.isArray(payload.subtitles)) state.subtitleTracks = payload.subtitles;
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
      if (autoPlay && !source.url?.includes('/never-starts/') && !source.url?.includes('/broken/') && !source.url?.includes('/live-dead/')) {
        realTimeout(() => emit('state', { state: 'playing' }), 5);
      }
    },
    play() { calls.push({ method: 'play' }); emit('state', { state: 'playing' }); },
    pause() { calls.push({ method: 'pause' }); emit('state', { state: 'paused' }); },
    seek(seconds) { calls.push({ method: 'seek', seconds }); state.currentTime = seconds; },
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
  return player;
}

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
  svc.state.lastSettingsPut = null;
  svc.state.resetMutable();
  resetLogoToneCache();
  const nora = svc.profilesByHousehold.maple.find((p) => p.id === 'maple-nora');
  nora.settings = {
    language: 'en',
    trailers: true,
    ask_after: 3,
    audio: ['original'],
    subtitles: ['en', 'nl'],
    subtitles_on: true,
    subtitle_size: 'medium',
    face: { animal: 'fox', colour: 'amber' },
  };
  const milo = svc.profilesByHousehold.maple.find((p) => p.id === 'maple-milo');
  milo.settings = {
    language: 'nl',
    trailers: true,
    ask_after: 3,
    audio: ['original'],
    subtitles: ['nl', 'en'],
    subtitles_on: true,
    subtitle_size: 'medium',
  };
});

function deviceEntries(household = 'maple', images = IMAGES_PREFIX) {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images })]];
}

const titleCards = (page) => page.screen.querySelectorAll('.card').filter((c) => 'id' in c.dataset);

async function openApp(path = '/?view=tv', { storedEntries = [], couchPlayer = undefined } = {}) {
  forgetLines();
  forgetMine();
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  for (const k of ['playing', 'refused', 'broken']) store[k].clear();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  await import(`../site/js/main.js?r3=${run++}`);
  return page;
}

// Part A: Profile pictures ---------------------------------------------------

test('all 23 animals have habits; household defaults are deterministic, unique per animal, own choice wins, >22 reuses with another colour', () => {
  assert.equal(ANIMALS.length, 23);
  assert.equal(FACE_COLOURS.length, 8);
  assert.equal(FACE_COLOURS[0], 'own');
  for (const a of ANIMALS) assert.ok(HABITS[a], `${a} has a habit`);

  // Order-independent across devices!
  const listA = [
    { id: 'p-1', face: { animal: 'fox', colour: 'plum' } },
    { id: 'p-2', face: null },
    { id: 'p-3', face: null },
    { id: 'p-4', face: null },
  ];
  const listB = [...listA].reverse();
  const resA = assignHouseholdFaces(listA);
  const resB = assignHouseholdFaces(listB);
  for (const p of listA) assert.deepEqual(resA.get(p.id), resB.get(p.id), `same across devices for ${p.id}`);

  // Own choice always wins, and no two people share an animal while unused ones exist.
  assert.deepEqual(resA.get('p-1'), { animal: 'fox', colour: 'plum', chosen: { animal: 'fox', colour: 'plum' } });
  const assignedAnimals = listA.map((p) => resA.get(p.id).animal);
  assert.equal(new Set(assignedAnimals).size, 4, 'every household member gets a distinct animal');

  // More than 22 profiles: first 22 get unique animals, 23..25 reuse an animal with a different colour!
  const big = Array.from({ length: 25 }, (_, i) => ({ id: `member-${String(i).padStart(2, '0')}`, face: null }));
  const bigRes = assignHouseholdFaces(big);
  const pairs = big.map((p) => `${bigRes.get(p.id).animal}:${bigRes.get(p.id).colour}`);
  assert.equal(new Set(pairs).size, 25, 'all 25 members get distinct (animal, colour) pairs');
  assert.equal(new Set(big.map((p) => bigRes.get(p.id).animal)).size, 22, 'all 22 animals that are handed out are used before reusing');
  const nonOwn = big.filter((p) => bigRes.get(p.id).colour !== 'own');
  assert.equal(nonOwn.length, 3, 'overflow profiles reuse an animal with another colour');
});

// Whoever never chose a face gets one from the household's ids. An animal that joins the set must not move those faces:
// people know each other by them.
test('the crow joins the set without changing the face of anybody who never chose one', () => {
  const faces = (list) => {
    const got = assignHouseholdFaces(list);
    return Object.fromEntries(list.map((p) => [p.id, got.get(p.id).animal]));
  };
  const people = (...ids) => ids.map((id) => ({ id }));
  // What these households got while there were 22 animals.
  assert.deepEqual(faces(people('solo')), { solo: 'bear' });
  assert.deepEqual(faces(people('maple-nora', 'maple-milo')), { 'maple-nora': 'sheep', 'maple-milo': 'rabbit' });
  assert.deepEqual(faces(people('anna', 'bram', 'chris', 'daan')), { anna: 'raccoon', bram: 'pig', chris: 'duck', daan: 'frog' });
  assert.deepEqual(faces(people('p-1', 'p-2', 'p-3', 'p-4', 'p-5', 'p-6', 'p-7')), {
    'p-1': 'dog', 'p-2': 'fox', 'p-3': 'monkey', 'p-4': 'penguin', 'p-5': 'elephant', 'p-6': 'lion', 'p-7': 'panda',
  });

  // Choosing the crow is for the one who does it: the others keep theirs, also with everybody at home.
  const [anna, ...rest] = people('anna', 'bram', 'chris', 'daan');
  const chosen = { ...anna, face: { animal: 'crow', colour: 'own' } };
  assert.deepEqual(faces([chosen, ...rest]), { anna: 'crow', bram: 'pig', chris: 'duck', daan: 'frog' });
  assert.equal(colourHex('crow', 'own'), '#b7abd6');
  const full = Array.from({ length: 22 }, (_, i) => ({ id: `member-${i}` }));
  const all = assignHouseholdFaces([{ id: 'member-x', face: { animal: 'crow', colour: 'own' } }, ...full]);
  assert.equal(new Set([...all.values()].map((f) => f.animal)).size, 23, 'with the crow chosen, 22 others still get 22 different animals');
  assert.ok(full.every((p) => all.get(p.id).colour === 'own'), 'and nobody needs another colour yet');
});

test('Picture editor on TV, desktop & phone previews on move, keeps on OK, Back leaves last kept, PUTs full settings with face', async () => {
  // TV: open Nora's settings -> Left onto big picture -> OK opens #/face!
  const tv = await openApp('/?view=tv&profile=maple-nora#/settings', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tv.screen.querySelector('.me-face'));
  assert.equal(tv.screen.querySelector('.is-focus').textContent, 'Switch person');
  tv.press('ArrowLeft');
  assert.ok(tv.screen.querySelector('.is-focus').classList.contains('me-face'));
  tv.press('Enter');
  assert.ok(tv.screen.querySelector('.face-pick'), 'picture editor opened');
  assert.equal(tv.screen.querySelectorAll('.face-tile').length, 23, 'all 23 animals shown');
  assert.equal(tv.screen.querySelectorAll('.face-swatch').length, 8, '8 background colours shown');
  assert.ok(!tv.screen.querySelector('.face-pick').textContent.match(/save|upload/i), 'no save or upload button');

  // Initial large face is fox / amber. Moving left previews elephant immediately WITHOUT saving! (The fox is the last of its row.)
  const big = () => tv.screen.querySelector('.face-big').querySelector('.avatar');
  assert.equal(big().dataset.animal, 'fox');
  assert.equal(big().dataset.colour, 'amber');
  const prevPutCount = svc.state.requests.filter((r) => r.method === 'PUT' && r.path === '/api/settings').length;
  tv.press('ArrowLeft');
  assert.equal(big().dataset.animal, 'elephant', 'moving over an animal shows it large at once');
  assert.equal(svc.state.requests.filter((r) => r.method === 'PUT' && r.path === '/api/settings').length, prevPutCount, 'previewing does not save');

  // Back without pressing OK leaves it as last kept (fox / amber)!
  tv.press('Escape');
  assert.ok(tv.screen.querySelector('.me'));
  assert.equal(tv.screen.querySelector('.me-face').querySelector('.avatar').dataset.animal, 'fox');

  // Reopen editor -> move to elephant -> OK keeps elephant -> move down to colour row -> pick teal -> OK keeps teal!
  tv.press('Enter');
  tv.press('ArrowLeft', 'Enter');
  await waitUntil(() => svc.state.lastSettingsPut?.face?.animal === 'elephant');
  assert.equal(svc.state.lastSettingsPut.language, 'en', 'PUT includes all settings fields');
  assert.deepEqual(svc.state.lastSettingsPut.face, { animal: 'elephant', colour: 'amber' });

  // Move to another animal without pressing OK, then press Down to colours and choose teal (index 4).
  tv.screen.querySelectorAll('.face-swatch')[4].click();
  await waitUntil(() => svc.state.lastSettingsPut?.face?.colour === 'teal');
  assert.deepEqual(svc.state.lastSettingsPut.face, { animal: 'elephant', colour: 'teal' });

  // Back shows elephant + teal on profile page, and Back to Home shows elephant + teal in the rail at once!
  tv.press('Escape');
  const meAv = tv.screen.querySelector('.me-face').querySelector('.avatar');
  assert.equal(meAv.dataset.animal, 'elephant');
  assert.equal(meAv.dataset.colour, 'teal');
  assert.equal(meAv.style.backgroundColor, colourHex('elephant', 'teal'));
  tv.press('Escape');
  assert.equal(tv.screen.querySelector('.rail-me').querySelector('.avatar').dataset.animal, 'elephant');
  assert.equal(tv.screen.querySelector('.rail-me').querySelector('.avatar').dataset.colour, 'teal');

  // Desktop & Phone: hovering previews on desktop, clicking keeps, and Home rail/tab updates immediately!
  for (const view of ['desktop', 'phone']) {
    const page = await openApp(`/?view=${view}&profile=maple-nora#/settings`, { storedEntries: deviceEntries('maple') });
    await waitUntil(() => page.screen.querySelector('.me-face'));
    page.screen.querySelector('.me-face').click();
    assert.ok(page.screen.querySelector('.face-pick'), view);
    const redPanda = page.screen.querySelectorAll('.face-tile').find((b) => b.dataset.animal === 'red-panda');
    if (view === 'desktop') {
      redPanda.fire('mouseenter');
      assert.equal(page.screen.querySelector('.face-big').querySelector('.avatar').dataset.animal, 'red-panda');
    }
    redPanda.click();
    await waitUntil(() => svc.state.lastSettingsPut?.face?.animal === 'red-panda');
    page.press('Escape');
    assert.equal(page.screen.querySelector('.me-face').querySelector('.avatar').dataset.animal, 'red-panda', view);
    page.press('Escape');
    const navAvatar = page.screen.querySelector(view === 'phone' ? '.tab-me' : '.rail-me').querySelector('.avatar');
    assert.equal(navAvatar.dataset.animal, 'red-panda', view);
  }
});

// Part B: Real Live TV -------------------------------------------------------

test('380 channels load fast with DOM virtualization, dark-logo pixel detection cached, clock advances now->next, 5m refresh, country drill-down & optimistic save rollback', async (t) => {
  svc.state.hasLiveTv = true;
  assert.equal(svc.liveChannels.length, 380);
  assert.equal(svc.liveChannels.filter((c) => c.now).length, 242);

  // Dark logo pixel detection decides once and remembers in localStorage!
  const fakeDom = install({ url: `${svc.origin}/?view=tv` });
  let draws = 0;
  const origCreate = document.createElement.bind(document);
  const makePixelImg = (rgba, empty = 0) => {
    document.createElement = (tag) => {
      if (tag === 'canvas') {
        return {
          width: 0,
          height: 0,
          getContext: () => ({
            clearRect() {},
            drawImage() { draws += 1; },
            getImageData: () => ({ data: new Uint8ClampedArray(Array.from({ length: 24 * 24 }, (_, i) => (i < empty ? [0, 0, 0, 0] : rgba)).flat()) }),
          }),
        };
      }
      return origCreate(tag);
    };
    return { naturalWidth: 64, naturalHeight: 32 };
  };
  const darkTile = origCreate('span');
  assert.equal(judgeLogoTone(makePixelImg([12, 12, 14, 255]), 'live-dark.png', darkTile), 'light');
  assert.ok(darkTile.classList.contains('is-light'), 'black logo gets light tile');
  assert.equal(draws, 1);
  // Second call uses remembered verdict without touching canvas!
  const darkTile2 = origCreate('span');
  assert.equal(judgeLogoTone(makePixelImg([12, 12, 14, 255]), 'live-dark.png', darkTile2), 'light');
  assert.ok(darkTile2.classList.contains('is-light'));
  assert.equal(draws, 1, 'tone decided only once per logo');
  assert.equal(logoToneOf('live-dark.png'), 'light');

  const brightTile = origCreate('span');
  assert.equal(judgeLogoTone(makePixelImg([245, 245, 245, 255]), 'live-bright.png', brightTile), 'dark');
  assert.ok(!brightTile.classList.contains('is-light'), 'bright logo stays on dark tile');
  assert.ok(!brightTile.classList.contains('is-free'), 'a filled square gets round corners');

  // A cut-out logo keeps its own shape, also the next time; one too dark to read gets the light tile all the same.
  for (const round of ['first', 'remembered']) {
    const cutOut = origCreate('span');
    assert.equal(judgeLogoTone(makePixelImg([250, 90, 10, 255], 200), 'live-cut.png', cutOut), 'free', round);
    assert.ok(cutOut.classList.contains('is-free') && !cutOut.classList.contains('is-light'), round);
  }
  assert.equal(judgeLogoTone(makePixelImg([12, 12, 14, 255], 200), 'live-cut-dark.png', origCreate('span')), 'light');
  assert.equal(judgeLogoTone(makePixelImg([245, 245, 245, 255], 12), 'live-corners.png', origCreate('span')), 'dark', 'only its corners are open');
  document.createElement = origCreate;

  // nowNext advances automatically from now -> next -> null as clock moves!
  const t0 = Date.now();
  const sampleCh = {
    id: 'ch-clock',
    fromService: true,
    now: { name: 'News at Eight', startAt: t0 - 10000, endAt: t0 + 10000 },
    next: { name: 'Weather Live', startAt: t0 + 10000, endAt: t0 + 30000 },
  };
  assert.equal(nowNext(sampleCh, new Date(t0)).now, 'News at Eight');
  assert.equal(nowNext(sampleCh, new Date(t0)).next, 'Weather Live');
  assert.equal(nowNext(sampleCh, new Date(t0 + 15000)).now, 'Weather Live', 'clock automatically advances to next');
  assert.equal(nowNext(sampleCh, new Date(t0 + 40000)), null, 'after next ends, returns null');

  // TV Live TV with 380 channels: list chips + kind chips + 4-col virtualized wall (<= 20 tiles in DOM)!
  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const listChips = tv.screen.querySelector('.live-chip-lists').querySelectorAll('.live-chip').map((b) => b.dataset.list);
  assert.equal(listChips[0], 'mine');
  assert.equal(listChips[1], 'nl');
  assert.ok(listChips.includes('gb'));
  const domCards = tv.screen.querySelectorAll('.live-tile').length;
  assert.ok(domCards > 0 && domCards <= 20, `TV virtualizes 380 channels: only ${domCards} tiles in DOM`);

  // No-logo, no-guide channel shows only its name in letters (no "no information", no progress bar)!
  const plainWave = tv.screen.querySelectorAll('.live-tile').find((c) => c.dataset.channel === 'ch-no-logo');
  assert.ok(plainWave, 'ch-no-logo materialized in NL all');
  assert.equal(plainWave.querySelector('.ch-logo-text').textContent, 'Plain Wave');
  assert.equal(plainWave.querySelector('.bar'), null);
  assert.doesNotMatch(plainWave.textContent, /no info|geen info/i);

  // Choosing GB chip switches to GB channels without changing URL stack!
  const gbChip = tv.screen.querySelector('.live-chip-lists').querySelectorAll('.live-chip').find((b) => b.dataset.list === 'gb');
  assert.ok(gbChip, 'GB chip in list row');
  gbChip.click();
  await waitUntil(() => tv.screen.querySelector('.live-chip-lists').querySelector('.live-chip.is-current')?.dataset?.list === 'gb'
    && tv.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  assert.ok(tv.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  tv.press('Escape');

  // Desktop & Phone virtualization check with 380 channels!
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  assert.ok(desk.screen.querySelectorAll('.live-tile').length < 80, 'desktop virtualizes 380 channels');

  const phone = await openApp('/?view=phone&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelectorAll('.channel-row[data-channel]').length > 0);
  assert.ok(phone.screen.querySelectorAll('.channel-row').length <= 25, 'phone virtualizes large channel lists');

  // 5-minute refresh asks GET /api/live again while the Live TV page stays open!
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  const liveReqsBefore = svc.state.requests.filter((r) => r.path === '/api/live').length;
  const tv5m = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  for (let i = 0; i < 80 && svc.state.requests.filter((r) => r.path === '/api/live').length <= liveReqsBefore; i++) await new Promise((r) => setImmediate(r));
  for (let i = 0; i < 80 && tv5m.screen.querySelectorAll('.live-tile[data-channel]').length < 4; i++) await new Promise((r) => setImmediate(r));
  const afterInitial = svc.state.requests.filter((r) => r.path === '/api/live').length;
  t.mock.timers.tick(300000);
  for (let i = 0; i < 80 && svc.state.requests.filter((r) => r.path === '/api/live').length <= afterInitial; i++) await new Promise((r) => setImmediate(r));
  assert.ok(svc.state.requests.filter((r) => r.path === '/api/live').length > afterInitial, '5-minute refresh re-asked /api/live');
  t.mock.timers.reset();
  tv5m.press('Escape');
  tv5m.press('Escape');

  // Optimistic channel save + rollback on service refusal!
  svc.state.refuseLiveSave = true;
  const inkItem = phone.screen.querySelectorAll('.channel-item').find((item) => item.textContent.includes('Ink Network'));
  inkItem.querySelector('.channel-menu').click();
  phone.screen.querySelector('.ask-buttons').querySelectorAll('button').find((b) => b.textContent === 'Save channel').click();
  assert.equal(store.isChannelSaved('ch-dark-logo'), true, 'optimistically saved at once');
  await waitUntil(() => !store.isChannelSaved('ch-dark-logo'), 1500);
});

test('Live TV playing via CouchPlayer: dead first source falls back at 10s, stop-before-open, row-scoped zap with 400ms dwell, browser empty canPlayType', async (t) => {
  svc.state.hasLiveTv = true;

  // Browser with empty canPlayType('application/vnd.apple.mpegurl') cannot play channels (real bridge.canPlayLive probe!).
  const realWebPage = install({ url: `${svc.origin}/?view=desktop` });
  const origDocCreate = document.createElement.bind(document);
  let hlsChecked = 0;
  document.createElement = (tag) => {
    const node = origDocCreate(tag);
    if (tag === 'video') {
      node.canPlayType = (mime) => {
        if (mime === 'application/vnd.apple.mpegurl') { hlsChecked += 1; return ''; }
        return '';
      };
    }
    return node;
  };
  const { resetBridge, canPlayLive } = await import('../site/js/bridge.js');
  resetBridge();
  assert.equal(canPlayLive(), false, 'empty canPlayType(mpegurl) -> false');
  assert.equal(hlsChecked, 1, 'probed application/vnd.apple.mpegurl once');
  document.createElement = origDocCreate;
  assert.ok(realWebPage);

  const noHlsBrowser = createFakeCouchPlayer({ platform: 'web', canPlayLive: false });
  const bPage = await openApp('/?view=desktop&profile=maple-nora#/live', { storedEntries: deviceEntries('maple'), couchPlayer: noHlsBrowser });
  await waitUntil(() => bPage.screen.querySelectorAll('.live-tile[data-channel]').length > 0);
  bPage.screen.querySelector('.live-tile[data-channel]').click();
  await waitUntil(() => bPage.screen.querySelector('.live-error') && !bPage.screen.querySelector('.live-error').hidden);
  assert.equal(bPage.screen.querySelector('.live-error').textContent, 'This channel plays on the TV, but not here.');
  assert.equal(svc.state.livePlays.length, 0, 'does not call POST /api/live/{id}/play when browser lacks HLS');
  bPage.press('Escape');

  // TV shell -> Sport kind -> play ch-dead-first -> source 0 never starts -> 10s fallback stops old then plays source 1!
  const fake = createFakeCouchPlayer({ platform: 'tizen', autoPlay: true });
  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  for (let i = 0; i < 4 && tv.screen.querySelector('.is-focus')?.dataset?.channel !== 'ch-dead-first'; i++) tv.press('ArrowRight');
  assert.equal(tv.screen.querySelector('.is-focus').dataset.channel, 'ch-dead-first');

  t.mock.timers.enable({ apis: ['setTimeout'] });
  tv.press('Enter');
  for (let i = 0; i < 60 && fake.calls.filter((c) => c.method === 'load').length < 1; i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.livePlays[0].source, 0);
  assert.ok(fake.calls.find((c) => c.method === 'load').source.url.includes('/live-dead/'));

  // Advance 10 seconds -> stops old connection before opening source 1!
  t.mock.timers.tick(10000);
  for (let i = 0; i < 60 && fake.calls.filter((c) => c.method === 'load').length < 2; i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.livePlays[1].source, 1);
  assert.ok(fake.calls.filter((c) => c.method === 'load')[1].source.url.includes('/live-ok/'));
  // Every load after the first must be preceded by a stop (single-connection rule!).
  const loadIndices = fake.calls.map((c, i) => (c.method === 'load' ? i : -1)).filter((i) => i >= 0);
  assert.ok(fake.calls.slice(loadIndices[0], loadIndices[1]).some((c) => c.method === 'stop'), 'old channel stopped before opening next source');

  // Zap up twice quickly inside Sport row -> ch-all-dead -> ch-sport-3; UI shows each at once, waits 400ms before opening ch-sport-3 ONLY!
  const playsBeforeZap = svc.state.livePlays.length;
  tv.press('ArrowUp');
  assert.equal(tv.screen.querySelector('.live-bar').querySelector('h1').textContent, 'Broken Arena 2', 'new channel shows at once');
  t.mock.timers.tick(200); // less than 400ms!
  assert.equal(svc.state.livePlays.length, playsBeforeZap, 'does not open channel during 400ms dwell');
  tv.press('ArrowUp');
  assert.equal(tv.screen.querySelector('.live-bar').querySelector('h1').textContent, 'Trackside Three', 'stays inside Sport row');
  t.mock.timers.tick(399);
  assert.equal(svc.state.livePlays.length, playsBeforeZap, 'still waiting until 400ms');
  t.mock.timers.tick(1);
  for (let i = 0; i < 60 && svc.state.livePlays.length <= playsBeforeZap; i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.livePlays[playsBeforeZap].channelId, 'ch-sport-3', 'opens only the channel stood still on');
  t.mock.timers.reset();

  // Exhausting all sources on ch-all-dead shows one plain sentence.
  // (The player only fails once it has the address: news before that belongs to the channel before.)
  const loads = () => fake.calls.filter((c) => c.method === 'load').length;
  const loadsBefore = loads();
  tv.press('ArrowDown');
  await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === 'ch-all-dead') && loads() === loadsBefore + 1);
  fake.emit('error', { code: 'DEAD' });
  await waitUntil(() => svc.state.livePlays.some((p) => p.channelId === 'ch-all-dead' && p.source === 1) && loads() === loadsBefore + 2);
  fake.emit('error', { code: 'DEAD' });
  await waitUntil(() => !tv.screen.querySelector('.live-error').hidden);
  assert.equal(tv.screen.querySelector('.live-error').textContent, 'This channel isn’t playing right now.');
  tv.press('Escape');
});

test('Search finds real channels and what is on now as one row "On TV now", only when something matches', async () => {
  svc.state.hasLiveTv = true;
  const page = await openApp('/?view=desktop&profile=maple-nora#/search', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelector('.search-input'));
  const input = page.screen.querySelector('.search-input');

  // Query matching what is on now ("Cup Final") -> "On TV now" row appears with Arena Sport 1!
  input.value = 'Cup Final';
  input.fire('input');
  await waitUntil(() => !page.screen.querySelector('.search-live.is-now').hidden);
  const liveSec = page.screen.querySelector('.search-live.is-now');
  assert.equal(liveSec.querySelector('h2').textContent, 'On TV now');
  assert.ok(liveSec.querySelectorAll('.ch-card').some((c) => c.dataset.channel === 'ch-dead-first'));

  // Query matching nothing on TV ("Lantern") -> "On TV now" stays hidden!
  input.value = 'Lantern';
  input.fire('input');
  await waitUntil(() => page.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'));
  // The hidden row "Popular now" has the same card, so this can be a moment before the answer.
  await waitUntil(() => page.screen.querySelector('.search-live.is-now').hidden);
});

// Part C: Small repairs ------------------------------------------------------

test('tests for all four user repairs (tracks dedup, controls quiet, conditional hours in clock, abilities height >= 1080) and overflow: clip', async (t) => {
  // 1. overflow: clip on .player
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  assert.match(baseCss, /\.player \{[^}]*overflow: clip;/);

  // 2. abilities().height is never under 1080 on a 900px laptop window!
  const prevScreen = globalThis.screen;
  const prevDpr = globalThis.devicePixelRatio;
  Object.defineProperty(globalThis, 'screen', { value: { width: 1440, height: 900 }, configurable: true });
  Object.defineProperty(globalThis, 'devicePixelRatio', { value: 1, configurable: true });
  install({ url: `${svc.origin}/?view=desktop` });
  const { resetBridge, deviceAbilities } = await import('../site/js/bridge.js');
  resetBridge();
  assert.equal(deviceAbilities().height, 1080, '900px laptop screen still gets 1080 height');
  Object.defineProperty(globalThis, 'screen', { value: { width: 3840, height: 2160 }, configurable: true });
  resetBridge();
  assert.equal(deviceAbilities().height, 2160, '4K screen gets 2160 height');
  Object.defineProperty(globalThis, 'screen', { value: prevScreen, configurable: true });
  Object.defineProperty(globalThis, 'devicePixelRatio', { value: prevDpr, configurable: true });

  // 3. Repeated identical 'tracks' events only fetch external subtitle ONCE (no request storm);
  //    clock omits hours for < 1h episode and shows hours for >= 1h movie;
  //    controls go to rest (.is-quiet) after 4s outside any part!
  const fake = createFakeCouchPlayer({
    platform: 'web',
    abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 },
  });
  const epPage = await openApp('/?view=tv&profile=maple-nora#/play/series-2002/1/2', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  await waitUntil(() => svc.state.subtitleRequests.length >= 1);

  const trackPayload = {
    audio: [{ id: 'a0', index: 0, language: 'en', active: true }],
    subtitles: [],
  };
  for (let i = 0; i < 6; i++) {
    fake.emit('tracks', { ...trackPayload, audio: [{ ...trackPayload.audio[0], active: i % 2 === 0 }] });
  }
  await waitMs(40);
  assert.equal(svc.state.subtitleRequests.length, 1, 'identical tracks list does not re-request subtitle');

  // Enable mock timers to verify controls go to rest (.is-quiet) after 4s and clock has no hours for 48m episode!
  t.mock.timers.enable({ apis: ['setTimeout'] });
  fake.emit('state', { state: 'playing' });
  fake.emit('time', { currentTime: 0.35 * 2880, duration: 2880 }); // where Nora left it
  fake.emit('time', { currentTime: 725, duration: 2880 }); // 12:05 / 48:00 (under 1 hour -> no hours!)
  const epTimes = epPage.screen.querySelectorAll('.player-time').map((n) => n.textContent);
  assert.deepEqual(epTimes, ['12:05', '48:00'], 'no hours when episode is under 1 hour');
  assert.ok(!epPage.screen.querySelector('.player').classList.contains('is-quiet'));
  // Tick extra time updates outside any part — paintOffer must NOT keep waking controls!
  t.mock.timers.tick(2000);
  fake.emit('time', { currentTime: 727, duration: 2880 });
  t.mock.timers.tick(2500);
  assert.ok(epPage.screen.querySelector('.player').classList.contains('is-quiet'), 'controls go to rest after 4s');
  t.mock.timers.reset();
  epPage.press('Escape');

  // Movie >= 1h shows hours in clock!
  const fakeM = createFakeCouchPlayer({ platform: 'tizen', abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 } });
  const movPage = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fakeM });
  await waitUntil(() => fakeM.calls.some((c) => c.method === 'load'));
  fakeM.emit('state', { state: 'playing' });
  fakeM.emit('time', { currentTime: 725, duration: 7200 }); // 2 hours
  const movTimes = movPage.screen.querySelectorAll('.player-time').map((n) => n.textContent);
  assert.deepEqual(movTimes, ['0:12:05', '2:00:00'], 'hours shown when movie is >= 1 hour');
  movPage.press('Escape');
});

test('subtitle 429/503 retries once (capped at 10s, never marked broken); file switch hides words and shows darkened picture until playing', async (t) => {
  // Plan sub-nl-matched: 429 Retry-After: 30 (capped at 10s), then 503 -> moves to sub-nl-other WITHOUT marking sub-nl-matched broken!
  svc.state.subtitlePlan.set('sub-nl-matched', [
    { status: 429, retryAfter: 30 },
    { status: 503, retryAfter: 5 },
  ]);
  const fake = createFakeCouchPlayer({
    platform: 'web',
    abilities: { containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 },
  });
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  await waitUntil(() => fake.calls.some((c) => c.method === 'load'));
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-en-good'));

  // Before 'playing', player is .is-opening (darkened still visible, no words even if time fires!).
  fake.emit('time', { currentTime: 5, duration: 7200 });
  assert.ok(page.screen.querySelector('.player').classList.contains('is-opening'));
  assert.ok(page.screen.querySelector('.player-still'), 'darkened title still exists');
  assert.equal(page.screen.querySelector('.player-words').hidden, true, 'no words before picture moves');

  // Once 'playing' fires: .is-opening clears and words appear!
  fake.emit('state', { state: 'playing' });
  assert.ok(!page.screen.querySelector('.player').classList.contains('is-opening'));
  await waitUntil(() => page.screen.querySelector('.player-words').hidden === false);

  // Switching file via Quality hides words and shows darkened still until new file plays!
  page.screen.querySelector('.player-quality').click();
  page.screen.querySelectorAll('.quality')[1].click();
  assert.ok(page.screen.querySelector('.player').classList.contains('is-opening'), 'darkened still back while switching file');
  assert.equal(page.screen.querySelector('.player-words').hidden, true, 'words cleared while switching file');
  await waitUntil(() => fake.calls.filter((c) => c.method === 'load').length === 2);
  fake.emit('time', { currentTime: 6, duration: 7200 });
  assert.equal(page.screen.querySelector('.player-words').hidden, true, 'still no words until new picture moves');
  fake.emit('state', { state: 'playing' });
  assert.ok(!page.screen.querySelector('.player').classList.contains('is-opening'));

  // Switch subtitles to Dutch -> hits 429 (Retry-After: 30, capped to 10s), retries once (503), then loads sub-nl-other without marking broken!
  page.press('Escape');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  page.screen.querySelector('.player-languages').click();
  const subCol = page.screen.querySelectorAll('.panel-column')[1];
  subCol.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Dutch')).click();
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-nl-matched'));
  await waitMs(40); // let loopback 429 response arrive and schedule the 10s retry timer
  assert.equal(svc.state.subtitleRequests.filter((r) => r.id === 'sub-nl-matched').length, 1);

  // Must wait 10s (capped from 30s) before retrying!
  t.mock.timers.tick(9999);
  await waitMs(20);
  assert.equal(svc.state.subtitleRequests.filter((r) => r.id === 'sub-nl-matched').length, 1);
  t.mock.timers.tick(1);
  await waitUntil(() => svc.state.subtitleRequests.some((r) => r.id === 'sub-nl-other'));
  assert.equal(svc.state.subtitleRequests.filter((r) => r.id === 'sub-nl-matched').length, 2, 'asked once more after Retry-After');
  assert.ok(svc.state.subtitleRequests.some((r) => r.id === 'sub-nl-other'), 'moved on to next candidate');
  assert.equal(store.broken.has('sub-nl-matched'), false, '429/503 subtitle is NEVER remembered as broken');
  t.mock.timers.reset();

  // Never two subtitle requests at a time — switching language aborts the in-flight request!
  let abortedFirst = false;
  let releaseHold;
  const hold = new Promise((r) => { releaseHold = r; });
  const realFetch = globalThis.fetch;
  globalThis.fetch = (input, init) => {
    if (String(input).includes('/api/subtitles/sub-en-good')) {
      return new Promise((resolve, reject) => {
        init?.signal?.addEventListener('abort', () => {
          abortedFirst = true;
          const err = new Error('Aborted');
          err.name = 'AbortError';
          reject(err);
        });
        hold.then(() => { if (!abortedFirst) resolve(realFetch(input, init)); });
      });
    }
    return realFetch(input, init);
  };
  try {
    const subCol2 = page.screen.querySelectorAll('.panel-column')[1];
    subCol2.querySelectorAll('.choice').find((c) => c.textContent.startsWith('English')).click();
    await waitMs(20);
    subCol2.querySelectorAll('.choice').find((c) => c.textContent.startsWith('Off')).click();
    assert.equal(abortedFirst, true, 'switching subtitles aborts the previous in-flight request');
  } finally {
    releaseHold();
    globalThis.fetch = realFetch;
  }
  page.press('Escape', 'Escape');
});

test('2-line card lettered names, 404 card picture shows name in letters, stale remembered page refreshes quietly with no error', async () => {
  // CSS checks: 2-line clamp on .composed .logo-text and smaller classes.
  const baseCss = readFileSync(new URL('../site/css/base.css', import.meta.url), 'utf8');
  assert.match(baseCss, /\.composed \.logo-text \{[^}]*-webkit-line-clamp: 2;/);
  assert.match(baseCss, /\.composed \.logo-text\.is-long \{/);
  assert.match(baseCss, /\.composed \.logo-text\.is-longer \{/);

  // Prime a cached Home page with an OLD images prefix and a title that will vanish (404) after service update!
  const first = await openApp('/?view=tv', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => first.screen.querySelectorAll('.person').length === 2);
  first.press('Enter');
  await waitUntil(() => titleCards(first).length > 5);
  const carried = [...first.stored.entries()];

  // Simulate service update with new images prefix!
  const newPrefix = '/img/ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100/';
  svc.state.imagesPrefix = newPrefix;

  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: carried });
  // Trigger a 404 image error on a titled card -> falls back to name in letters, NOT an empty surface!
  const lantern = titleCards(page).find((c) => c.dataset.id === 'movie-2001');
  const artImg = lantern.querySelector('img.art');
  artImg.fire('error');
  assert.ok(lantern.querySelector('.face').classList.contains('is-missing'));
  assert.equal(lantern.querySelector('.logo-text').textContent, 'The Lantern Maker', '404 card shows its name in letters');
  assert.equal(page.screen.querySelector('.away-bar'), null, '404 picture never shows an error');

  // Quiet refresh picks up the new images prefix cleanly!
  await waitUntil(() => titleCards(page).some((c) => c.querySelector('img.art')?.src?.includes(newPrefix)));

  // Opening a remembered title that now answers 404 unknown_title leaves quietly with no error!
  svc.state.dropTitles.add('movie-2004');
  const staleCard = titleCards(page).find((c) => c.dataset.id === 'movie-2004');
  assert.ok(staleCard);
  staleCard.click();
  // Returns quietly to Home (never an error screen) and drops the stale title from cache!
  await waitUntil(() => !page.screen.querySelector('.row-episodes') && titleCards(page).some((c) => c.dataset.id === 'movie-2001'));
  assert.equal(page.screen.querySelector('.away-bar'), null, 'stale 404 title never shows an error');
});
