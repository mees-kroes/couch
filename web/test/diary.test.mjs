import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { createDiary, diary, normalizeRoute, sanitizeFileId, sanitizeText } from '../site/js/diary.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.notReadyProfiles.clear();
  svc.state.requests.length = 0;
  svc.state.resetMutable();
});

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

function createFakeCouchPlayer({ platform = 'tizen', model = 'UE55NU7100', canPlayLive = true } = {}) {
  const handlers = new Map();
  const state = { state: 'idle', currentTime: 0, duration: 0 };
  return {
    platform,
    model,
    canPlayLive: () => canPlayLive,
    state,
    abilities: () => ({ containers: ['mp4', 'mkv'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    load(src) { state.state = 'loading'; state.currentTime = src.startTime || 0; },
    play() {},
    pause() {},
    stop() { state.state = 'idle'; },
    seek() {},
    setAudioTrack() {},
    setSubtitleTrack() {},
    setVolume() {},
    setMuted() {},
    getState() { return { ...state }; },
    on(event, fn) {
      if (!handlers.has(event)) handlers.set(event, new Set());
      handlers.get(event).add(fn);
      return () => handlers.get(event)?.delete(fn);
    },
    emit(event, payload) {
      if (event === 'state' && payload?.state) state.state = payload.state;
      if (event === 'time' && Number.isFinite(payload?.duration)) state.duration = payload.duration;
      for (const fn of [...(handlers.get(event) ?? [])]) fn(payload);
    },
  };
}

async function openApp(path, { storedEntries = [], couchPlayer = null } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?di=${run++}`);
  return page;
}

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

test('Part 3 privacy & normalization: strips stream URLs, codes, tokens, filenames, queries; route patterns only', () => {
  assert.equal(normalizeRoute('/api/title/movie-2001?profile=maple-nora'), '/api/title/{id}');
  assert.equal(normalizeRoute('/api/play/play00001/check?profile=maple-nora'), '/api/play/{id}/check');
  assert.equal(normalizeRoute('/api/live/ch-nl-1/play?profile=maple-nora'), '/api/live/{id}/play');
  assert.equal(normalizeRoute('/img/00112233/card/abc.jpg'), '/img/{size}');
  assert.equal(normalizeRoute('https://cdn.example/stream/secret.mkv?token=12345'), '/external');

  const dirty = 'Failed Bearer secretTok12345678901234567890 at https://cdn.example/v/Movie.2024.2160p.mkv?sig=abc code M4KP7WXR file Movie.2024.mkv';
  const clean = sanitizeText(dirty);
  assert.ok(!clean.includes('secretTok'), clean);
  assert.ok(!clean.includes('cdn.example'), clean);
  assert.ok(!clean.includes('Movie.2024.mkv'), clean);
  assert.ok(!clean.includes('M4KP7WXR'), clean);
  assert.ok(!clean.includes('sig=abc'), clean);
  assert.equal(normalizeRoute('/api/row/because-movie-603?profile=maple-nora'), '/api/row/{id}');
  assert.equal(sanitizeText('ws://10.0.0.5/x closed, password="hunter2", asked /api/search?q=secret twice'), '[url] closed, password="[redacted]", asked /api/search twice');
  assert.equal(sanitizeText('Did it work? No: 12:30:45, code=-1004 in state PREPARED'), 'Did it work? No: 12:30:45, code=-1004 in state PREPARED', 'ordinary words stay');

  assert.equal(sanitizeFileId('movie-2001-4k-1'), 'movie-2001-4k-1');
  assert.equal(sanitizeFileId('https://cdn.example/file.mkv'), null);
  assert.equal(sanitizeFileId('Inception.2010.2160p.mkv'), null);
  assert.equal(sanitizeFileId('/path/to/video.mp4'), null);
});

test('Part 3 automatic collectors: (a) errors/rejections in 5s, (b) failed API calls, (c) steps/bursts/search word count only, (d) player telemetry, (e) slow moments, (f) crash mark & goodbye', async (t) => {
  // Pre-seed crash mark in localStorage to simulate previous run ending without goodbye!
  const entries = [
    ...deviceEntries('maple'),
    ['couch-diary-alive', JSON.stringify({ at: Date.now() - 5000, screen: 'play' })],
  ];

  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries, couchPlayer: fake });
  for (let i = 0; i < 80 && !page.screen.querySelector('.card'); i++) await new Promise((r) => setImmediate(r));

  // (f) Crash mark was recorded on startup and flushes within 5 seconds!
  assert.ok(diary.entries().some((e) => e.kind === 'crash' && e.screen === 'play'), 'crash entry recorded from leftover alive mark');
  t.mock.timers.tick(5000);
  for (let i = 0; i < 80 && (svc.state.diaryReports.length < 1 || diary.outbox().length > 0); i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.diaryReports.length, 1, 'crash/error flushed within 5s');
  const firstReport = svc.state.diaryReports[0].body;
  assert.equal(firstReport.app.view, 'tv');
  assert.equal(firstReport.app.player, 'tizen');
  assert.equal(firstReport.app.model, 'UE55NU7100');
  assert.ok(['full', 'light', 'none'].includes(firstReport.app.motion));
  assert.ok(firstReport.entries.some((e) => e.kind === 'crash'));

  // (a) Uncaught error & unhandledrejection captured and flushed within 5s!
  const countBeforeErr = svc.state.diaryReports.length;
  page.window.fire('error', { error: new Error('Boom at https://cdn.example/secret.mkv code M4KP7WXR') });
  page.window.fire('unhandledrejection', { reason: new Error('Rejected Bearer deadbeefdeadbeefdeadbeefdeadbeef') });
  t.mock.timers.tick(5000);
  for (let i = 0; i < 80 && svc.state.diaryReports.length <= countBeforeErr; i++) await new Promise((r) => setImmediate(r));
  const errReport = svc.state.diaryReports.at(-1).body;
  const errEntries = errReport.entries.filter((e) => e.kind === 'error');
  assert.equal(errEntries.length, 2, 'both uncaught error and unhandledrejection collected');
  const errJson = JSON.stringify(errReport);
  assert.ok(!errJson.includes('cdn.example') && !errJson.includes('M4KP7WXR') && !errJson.includes('deadbeef'), 'secrets/URLs redacted in error reports');

  // (c) Key press burst coalescing: 5 rapid arrow presses -> at most ONE step entry after burst settles!
  const entriesBeforeKeys = diary.entries().length;
  page.press('ArrowRight', 'ArrowRight', 'ArrowRight', 'ArrowRight', 'ArrowRight');
  t.mock.timers.tick(500);
  const keySteps = diary.entries().slice(entriesBeforeKeys).filter((e) => e.kind === 'step' && e.what === 'keys');
  assert.equal(keySteps.length, 1, 'key burst produces at most 1 entry');

  // (c) Search records ONLY word count, NEVER the typed words!
  diary.searchCount('secret dinosaur movie');
  const searchStep = diary.entries().at(-1);
  assert.equal(searchStep.kind, 'step');
  assert.equal(searchStep.what, 'search');
  assert.equal(searchStep.id, '3', 'only word count recorded');
  assert.ok(!JSON.stringify(searchStep).includes('dinosaur'), 'search words never recorded');

  // (b) Failed API call recorded with route pattern, status, ms!
  svc.state.titleError.set('movie-2004', { status: 500, error: 'internal' });
  const { source } = await import('../site/js/source.js');
  await source.titleDetail('maple-nora', 'movie-2004');
  const callEntry = diary.entries().find((e) => e.kind === 'call' && e.route === '/api/title/{id}' && e.status === 500);
  assert.ok(callEntry, 'failed API call recorded with normalized route');
  assert.ok(typeof callEntry.ms === 'number');

  // (e) Slow moments: >1s start/screen, >300ms key!
  diary.slow('key', 420);
  assert.ok(diary.entries().some((e) => e.kind === 'slow' && e.what === 'key' && e.ms === 420));

  // Periodic flush every 2 minutes delivers non-error entries!
  const countBefore2m = svc.state.diaryReports.length;
  t.mock.timers.tick(2 * 60 * 1000);
  for (let i = 0; i < 80 && svc.state.diaryReports.length <= countBefore2m; i++) await new Promise((r) => setImmediate(r));
  assert.ok(svc.state.diaryReports.length > countBefore2m, 'non-error entries flushed every 2 minutes');

  // Clean hide removes alive mark (goodbye) so next start does NOT report a crash!
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(page.stored.get('couch-diary-alive'), undefined, 'goodbye removes alive mark');
  t.mock.timers.reset();
});

test('Part 3 player telemetry (d): first_picture, stall + resumed with length, file_failed with code, ended', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  for (let i = 0; i < 80 && fake.state.state !== 'loading'; i++) await new Promise((r) => setImmediate(r));

  t.mock.timers.tick(800);
  fake.emit('time', { currentTime: 0, duration: 7080 });
  fake.emit('state', { state: 'playing' });

  // Stall for 2300ms, then resume!
  fake.emit('state', { state: 'buffering' });
  t.mock.timers.tick(2300);
  fake.emit('state', { state: 'playing' });

  // File error with player code, then exit!
  fake.emit('error', { code: 'MEDIA_ERR_DECODE', message: 'decode error' });
  page.press('Escape');

  const playEntries = diary.entries().filter((e) => e.kind === 'play');
  const firstPic = playEntries.find((e) => e.event === 'first_picture');
  const stall = playEntries.find((e) => e.event === 'stall');
  const resumed = playEntries.find((e) => e.event === 'resumed');
  const failed = playEntries.find((e) => e.event === 'file_failed');
  const ended = playEntries.find((e) => e.event === 'ended');

  assert.ok(firstPic && firstPic.ms >= 800, 'first_picture records startup ms');
  assert.ok(stall && stall.ms === 2300, `stall records stall length (${stall?.ms})`);
  assert.ok(resumed && resumed.ms === 2300, 'resumed records stall length');
  assert.ok(failed && failed.code === 'MEDIA_ERR_DECODE', 'file_failed records player code');
  assert.ok(ended, 'ended recorded on player close');
  t.mock.timers.reset();
});

test('A standstill in the logbook: not the moment of loading after a jump, and not the time somebody has it paused', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  const fake = createFakeCouchPlayer();
  const page = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: fake });
  for (let i = 0; i < 80 && fake.state.state !== 'loading'; i++) await new Promise((r) => setImmediate(r));
  t.mock.timers.tick(800);
  fake.emit('time', { currentTime: 0, duration: 7080 });
  fake.emit('state', { state: 'playing' });
  const stalls = () => diary.entries().filter((e) => e.kind === 'play' && e.event === 'stall').map((e) => e.ms);
  const before = stalls().length;

  t.mock.timers.tick(5000);
  page.press('ArrowRight'); // a jump
  fake.emit('state', { state: 'buffering' });
  t.mock.timers.tick(700);
  fake.emit('state', { state: 'playing' });
  assert.equal(stalls().length, before, 'loading for a moment after a jump is no standstill');

  t.mock.timers.tick(5000);
  page.press('ArrowRight');
  fake.emit('state', { state: 'buffering' });
  t.mock.timers.tick(4500);
  fake.emit('state', { state: 'playing' });
  assert.deepEqual(stalls().slice(before), [4500], 'a long one is, with all of its time');

  t.mock.timers.tick(5000);
  fake.emit('state', { state: 'buffering' });
  t.mock.timers.tick(1200);
  fake.emit('state', { state: 'paused' });
  t.mock.timers.tick(600_000);
  fake.emit('state', { state: 'playing' });
  assert.deepEqual(stalls().slice(before), [4500, 1200], 'the ten minutes of the pause do not count');
  page.press('Escape');
  t.mock.timers.reset();
});

test('Part 3 rings, payload limits (300 mem, 60 storage, 200 outbox, 100 entries / 60 KB per POST), and silent offline retry', async () => {
  install({ url: `${svc.origin}/?view=desktop` });
  const { resetServiceSource, source } = await import('../site/js/source.js');
  const token = svc.issueToken('maple');
  localStorage.setItem('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  resetServiceSource();
  await source.health(); // the logbook only goes to a service that says it has one

  // Offline while recording 350 entries -> mem ring capped at 300, outbox capped at 200, storage ring capped at 60!
  svc.state.diaryStatus = 500;
  const d = createDiary();
  d.start({ view: 'desktop' }, { isDemo: false });
  for (let i = 0; i < 350; i++) d.step('open', 'home', `item-${i}-${'x'.repeat(20)}`);
  assert.equal(d.entries().length, 300, 'in-memory ring capped at 300');
  assert.equal(d.outbox().length, 200, 'offline outbox capped at 200');

  const resFail = await d.flush();
  assert.equal(resFail.ok, false);
  assert.equal(source.isAway(), false, 'failed /api/diary NEVER triggers away bar');

  const stored = JSON.parse(localStorage.getItem('couch-diary'));
  assert.equal(stored.ring.length, 60, 'stored ring capped at 60');
  assert.equal(stored.outbox.length, 200, 'stored outbox capped at 200');

  // Back online -> sends at most 100 entries and <= 60 KB per POST!
  svc.state.diaryStatus = 200;
  const resOk = await d.flush();
  assert.equal(resOk.ok, true);
  assert.equal(svc.state.diaryReports.length, 1);
  const sent = svc.state.diaryReports[0].body;
  assert.ok(sent.entries.length <= 100, `batch <= 100 entries (${sent.entries.length})`);
  assert.ok(Buffer.byteLength(JSON.stringify(sent), 'utf8') <= 60 * 1024, 'batch <= 60 KB');
  d.reset();
});

test('Part 3 ONE BUTTON "Something is wrong" on Settings, Player, loading/live/connect error screens -> "Sent, thank you" / "Will be sent later" (no form)', async () => {
  // 1. Settings page (me.js): one press sends history & says "Sent, thank you" (no form/dialog!).
  const sPage = await openApp('/?view=desktop&profile=maple-nora#/settings', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => sPage.screen.querySelector('.btn-trouble'));
  const sBtn = sPage.screen.querySelector('.btn-trouble');
  assert.equal(sBtn.textContent, 'Something is wrong');
  sBtn.click();
  await waitUntil(() => sBtn.textContent === 'Sent, thank you');
  assert.equal(sPage.screen.querySelector('.ask'), null, 'no form or question dialog opened');
  assert.ok(svc.state.diaryReports.some((r) => r.body.trouble?.screen === 'settings'));

  // 2. Offline / server unavailable -> says "Will be sent later" and sends when back online!
  svc.state.diaryStatus = 500;
  const sPage2 = await openApp('/?view=desktop&profile=maple-nora#/settings', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => sPage2.screen.querySelector('.btn-trouble'));
  const sBtn2 = sPage2.screen.querySelector('.btn-trouble');
  sBtn2.click();
  await waitUntil(() => sBtn2.textContent === 'Will be sent later');
  assert.equal(sPage2.screen.querySelector('.away-bar'), null, 'never shows away bar on diary failure');

  // 3. Not in the player: the logbook sends by itself what went wrong.
  svc.state.diaryStatus = 200;
  const pPage = await openApp('/?view=tv&profile=maple-nora#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: createFakeCouchPlayer() });
  await waitUntil(() => pPage.screen.querySelector('.player-quality'));
  assert.equal(pPage.screen.querySelector('.player-bar .btn-trouble'), null);
  pPage.press('Escape');
  await waitMs(30);

  // 4. Live TV failure screen has the button (and Dutch wording when lang=nl: "Er gaat iets mis" -> "Verstuurd, bedankt")!
  svc.state.hasLiveTv = true;
  const lPage = await openApp('/?view=desktop&profile=maple-nora&lang=nl#/channel/ch-all-dead', {
    storedEntries: deviceEntries('maple'),
    couchPlayer: createFakeCouchPlayer({ platform: 'web', canPlayLive: false }),
  });
  await waitUntil(() => lPage.screen.querySelector('.live-error-actions')?.querySelector('.btn-trouble'));
  const lBtn = lPage.screen.querySelector('.live-error-actions').querySelector('.btn-trouble');
  assert.equal(lBtn.textContent, 'Er gaat iets mis');
  lBtn.click();
  await waitUntil(() => lBtn.textContent === 'Verstuurd, bedankt');

  // 5. Connect screen: NO button initially; appears on offline error and says "Will be sent later" (since not connected yet)!
  svc.state.away = true;
  const cPage = await openApp('/?view=desktop', { storedEntries: [] });
  assert.equal(cPage.screen.querySelector('.btn-trouble'), null, 'no trouble button before error on connect screen');
  const input = cPage.screen.querySelector('.connect-input');
  input.value = 'M4KP7WXR';
  input.fire('input');
  await waitUntil(() => cPage.screen.querySelector('.btn-trouble'));
  const cBtn = cPage.screen.querySelector('.btn-trouble');
  cBtn.click();
  await waitUntil(() => cBtn.textContent === 'Will be sent later');
});
