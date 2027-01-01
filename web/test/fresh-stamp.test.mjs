import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, beforeEach, test } from 'node:test';
import { computeBuild, writeVersion } from '../scripts/stamp.mjs';
import { createFresh, fresh, versionUrl } from '../site/js/fresh.js';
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

async function openApp(path, { storedEntries = [], sessionEntries = null, couchBase = undefined, couchPlayer = undefined } = {}) {
  const page = install({ url: `${svc.origin}${path}`, sessionEntries, couchBase, couchPlayer });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?fr=${run++}`);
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

async function drain(rounds = 40) {
  for (let i = 0; i < rounds; i++) await new Promise((r) => setImmediate(r));
}

test('Part 4 scripts/stamp.mjs: writes short deterministic hash in version.json, excludes version.json, avatars/ and t56/', () => {
  const dir = mkdtempSync(join(tmpdir(), 'couch-stamp-'));
  try {
    mkdirSync(join(dir, 'js'), { recursive: true });
    mkdirSync(join(dir, 'avatars'), { recursive: true });
    mkdirSync(join(dir, 'assets', 'avatars'), { recursive: true });
    mkdirSync(join(dir, 't56'), { recursive: true });
    writeFileSync(join(dir, 'index.html'), '<!doctype html><title>Couch</title>');
    writeFileSync(join(dir, 'js', 'main.js'), 'console.log(1);');
    writeFileSync(join(dir, 'avatars', 'fox.svg'), '<svg>1</svg>');
    writeFileSync(join(dir, 'assets', 'avatars', 'owl.svg'), '<svg>1</svg>');
    writeFileSync(join(dir, 't56', 'main.js'), 'var old = 1;');

    const b1 = computeBuild(dir);
    assert.match(b1, /^[0-9a-f]{12}$/, 'short hex build hash');

    // Running CLI writes <folder>/version.json.
    const scriptPath = new URL('../scripts/stamp.mjs', import.meta.url).pathname;
    execFileSync(process.execPath, [scriptPath, dir]);
    const written = JSON.parse(readFileSync(join(dir, 'version.json'), 'utf8'));
    assert.deepEqual(written, { build: b1, release: 1 });

    // Re-running after version.json exists produces the exact same build (version.json excluded).
    assert.equal(computeBuild(dir), b1);

    // Changing avatars/, assets/avatars/, or t56/ does NOT change the build!
    writeFileSync(join(dir, 'avatars', 'fox.svg'), '<svg>CHANGED</svg>');
    writeFileSync(join(dir, 'assets', 'avatars', 'owl.svg'), '<svg>CHANGED</svg>');
    writeFileSync(join(dir, 't56', 'main.js'), 'var old = 999;');
    assert.equal(computeBuild(dir), b1, 'avatars/ and t56/ are ignored');

    // Changing an app file DOES change the build!
    writeFileSync(join(dir, 'js', 'main.js'), 'console.log(2);');
    const { build: b2 } = writeVersion(dir);
    assert.notEqual(b2, b1, 'app file change produces a new build');
    assert.deepEqual(JSON.parse(readFileSync(join(dir, 'version.json'), 'utf8')), { build: b2, release: 1 });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Part 4 fresh.js: checks at start, every 30m, visibility return after 10m, player close, COUCH_BASE, and ignores missing/broken version.json', async (t) => {
  // Packaged TV app uses COUCH_BASE for version.json!
  install({ url: 'file:///opt/app/index.html', couchBase: `${svc.origin}/` });
  assert.equal(versionUrl(), `${svc.origin}/version.json`);

  // Missing (404) or broken JSON version.json does nothing at all!
  svc.state.versionJson = null;
  let reloads = 0;
  const fMissing = createFresh({ reload: () => { reloads += 1; } });
  fMissing.start({ ui: {} }, { isDemo: false });
  await drain();
  assert.equal(fMissing.build(), null);
  assert.equal(reloads, 0);
  fMissing.reset();

  svc.state.versionJson = '{not valid json';
  const fBroken = createFresh({ reload: () => { reloads += 1; } });
  fBroken.start({ ui: {} }, { isDemo: false });
  await drain();
  assert.equal(fBroken.build(), null);
  assert.equal(reloads, 0);
  fBroken.reset();

  // Check schedule with fake timers: start, 30m periodic, return to view after 10m (not 5m), and after player closes!
  svc.state.versionRequests.length = 0;
  svc.state.versionJson = { build: 'build-001' };
  install({ url: `${svc.origin}/?view=tv` });
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });

  const f = createFresh({ reload: () => { reloads += 1; } });
  f.start({ ui: {} }, { isDemo: false });
  for (let i = 0; i < 80 && f.build() !== 'build-001'; i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.versionRequests.length, 1, 'checked at start');
  assert.match(svc.state.versionRequests[0].search, /^\?_=\d+$/, 'cache-busted request');
  assert.equal(f.build(), 'build-001');

  // Hide for only 5 minutes and return -> does NOT check!
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  t.mock.timers.tick(5 * 60 * 1000);
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  await drain(20);
  assert.equal(svc.state.versionRequests.length, 1, 'does not check when away < 10 minutes');

  // Hide for 10 minutes and return -> checks!
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  t.mock.timers.tick(10 * 60 * 1000);
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  for (let i = 0; i < 80 && svc.state.versionRequests.length < 2; i++) await new Promise((r) => setImmediate(r));
  await drain(20);
  assert.equal(svc.state.versionRequests.length, 2, 'checks when returning to view after 10 minutes');

  // 30 minutes periodic check!
  t.mock.timers.tick(30 * 60 * 1000);
  for (let i = 0; i < 80 && svc.state.versionRequests.length < 3; i++) await new Promise((r) => setImmediate(r));
  await drain(20);
  assert.equal(svc.state.versionRequests.length, 3, 'checks every 30 minutes');

  // Player close triggers check!
  f.onPlayerClose();
  for (let i = 0; i < 80 && svc.state.versionRequests.length < 4; i++) await new Promise((r) => setImmediate(r));
  assert.equal(svc.state.versionRequests.length, 4, 'checks after player closes');

  assert.equal(reloads, 0, 'never reloads while build stays build-001');
  f.reset();
  t.mock.timers.reset();
});

test('Part 4 calm reload & busy guards: reloads on 60s idle or hidden, NEVER while playing/waiting/dialog/menu/typing, NEVER twice for same build', async (t) => {
  svc.state.versionJson = { build: 'v1' };
  install({ url: `${svc.origin}/?view=tv` });
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });

  let reloads = 0;
  const mockApp = {
    view: 'tv',
    isOpening: false,
    isConnecting: false,
    here: { route: { name: 'home' } },
    keep: () => {},
    ui: { player: null, loading: null, waiting: false, ask: null, focus: { open: false } },
  };
  const f = createFresh({ reload: () => { reloads += 1; } });
  f.start(mockApp, { isDemo: false });
  for (let i = 0; i < 80 && f.build() !== 'v1'; i++) await new Promise((r) => setImmediate(r));

  // New build published!
  svc.state.versionJson = { build: 'v2' };

  // Busy Case 1: playing -> NEVER reloads!
  mockApp.ui.player = { active: true };
  await f.check();
  assert.equal(f.pending(), 'v2');
  t.mock.timers.tick(90 * 1000);
  assert.equal(reloads, 0, 'never reloads while playing');

  // Busy Case 2: waiting/fetching -> NEVER reloads!
  mockApp.ui.player = null;
  mockApp.ui.loading = { isReal: true };
  t.mock.timers.tick(65 * 1000);
  assert.equal(reloads, 0, 'never reloads while waiting/fetching');

  // Busy Case 3: dialog open (ask) -> NEVER reloads!
  mockApp.ui.loading = null;
  mockApp.ui.ask = { open: true };
  t.mock.timers.tick(65 * 1000);
  assert.equal(reloads, 0, 'never reloads while a question is open');

  // Busy Case 4: rail menu open -> NEVER reloads!
  mockApp.ui.ask = null;
  mockApp.ui.focus.open = true;
  t.mock.timers.tick(65 * 1000);
  assert.equal(reloads, 0, 'never reloads while menu is open');

  // Busy Case 5: typing in an input -> NEVER reloads!
  mockApp.ui.focus.open = false;
  const inp = document.createElement('input');
  document.body.append(inp);
  inp.focus();
  t.mock.timers.tick(65 * 1000);
  assert.equal(reloads, 0, 'never reloads while typing');
  inp.blur();
  inp.remove();

  // Pressing a key resets the 60s calm countdown!
  f.notePress();
  t.mock.timers.tick(45 * 1000);
  assert.equal(reloads, 0, '45s after key press: not calm yet');
  f.notePress();
  t.mock.timers.tick(45 * 1000);
  assert.equal(reloads, 0, 'reset by key press: still not calm');
  t.mock.timers.tick(16 * 1000);
  assert.equal(reloads, 1, 'reloaded silently after 60s without any press');

  // Never reloads twice for the same build (remembered in sessionStorage)!
  const sessionCopy = new Map([['couch-fresh-reloaded', sessionStorage.getItem('couch-fresh-reloaded')]]);
  assert.equal(sessionCopy.get('couch-fresh-reloaded'), 'v2');
  const f2 = createFresh({ reload: () => { reloads += 1; } });
  // Even if server still answers v2 while page started thinking it was v1 (e.g. stale cache), sessionStorage blocks loop!
  svc.state.versionJson = { build: 'v1' };
  f2.start(mockApp, { isDemo: false });
  for (let i = 0; i < 80 && f2.build() !== 'v1'; i++) await new Promise((r) => setImmediate(r));
  svc.state.versionJson = { build: 'v2' };
  await f2.check();
  t.mock.timers.tick(70 * 1000);
  assert.equal(reloads, 1, 'never reloads twice for the same build v2');
  f.reset();
  f2.reset();
  t.mock.timers.reset();
});

test('Part 4 end-to-end silent reload: same person, page, place, and focus come back on hidden reload without word or button', async () => {
  svc.state.versionJson = { build: 'rel-1' };
  svc.state.hasLiveTv = true;

  // Open TV as Nora on Home, navigate right to card #2, then move down to row 2!
  const entries = deviceEntries('maple');
  const page1 = await openApp('/?view=tv&profile=maple-nora#/home', { storedEntries: entries });
  await waitUntil(() => page1.screen.querySelectorAll('.card').filter((c) => c.dataset.id).length > 5 && fresh.build() === 'rel-1');
  page1.press('ArrowRight', 'ArrowDown', 'ArrowRight');
  const focusedBefore = page1.screen.querySelector('.is-focus');
  const focusedId = focusedBefore?.dataset?.id;
  assert.ok(focusedId, 'focused a specific title card before reload');

  // New build arrives -> check -> user hides page -> fresh triggers silent reload BEFORE TV reopen()!
  let reloaded = false;
  fresh.setReload(() => { reloaded = true; });
  svc.state.versionJson = { build: 'rel-2' };
  await fresh.check();
  assert.equal(fresh.pending(), 'rel-2');
  assert.equal(page1.screen.querySelector('.ask'), null, 'no update dialog or word shown');

  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(reloaded, true, 'silently reloaded when page became hidden');

  // Carry BOTH localStorage and sessionStorage into the freshly reloaded page (no hash in URL — real reload!).
  const nextLocal = [...page1.stored.entries()];
  const nextSession = new Map(page1.sessionStored.entries());
  assert.equal(nextSession.get('couch-fresh-reloaded'), 'rel-2');
  assert.ok(nextSession.get('couch-fresh-resume'), 'resume marker saved in sessionStorage');

  const page2 = await openApp('/?view=tv', { storedEntries: nextLocal, sessionEntries: nextSession });
  await waitUntil(() => page2.screen.querySelectorAll('.card').filter((c) => c.dataset.id).length > 5);

  // Came straight back to Nora's Home page (NOT "Who's watching"!) with the EXACT same card focused!
  assert.equal(page2.screen.querySelector('.opening'), null, 'did NOT fall back to Who is watching');
  assert.equal(page2.screen.querySelector('.is-focus')?.dataset?.id, focusedId, 'exact same focused title card came back');
});
