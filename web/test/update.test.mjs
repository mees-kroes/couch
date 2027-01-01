// The version on someone's own page, the button that looks for a newer one, and the number that counts up.
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { writeVersion } from '../scripts/stamp.mjs';
import { fresh } from '../site/js/fresh.js';
import { RELEASE } from '../site/js/version.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => { realTimeout(r, ms); });
async function waitUntil(check, what, timeoutMs = 4000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(15);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => { svc.state.requests.length = 0; svc.state.resetMutable(); svc.state.versionJson = null; });
afterEach(() => { delete globalThis.CouchAndroid; });

// Our app around the page. It says nothing by itself: a test tells what it finds.
function androidShell(version = '1.4', code = 5) {
  const listeners = new Set();
  const shell = { looked: 0, tell: (state) => { for (const fn of [...listeners]) fn({ state }); } };
  globalThis.CouchAndroid = {
    about: () => JSON.stringify({ platform: 'android', app_version: version, version_code: code, update_waiting: null, updates_allowed: true }),
    lookForUpdate() { shell.looked += 1; },
  };
  shell.player = {
    platform: 'android',
    abilities: () => ({ containers: ['mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    on(event, fn) { if (event === 'update') listeners.add(fn); return () => listeners.delete(fn); },
    getState: () => ({ state: 'idle' }), stop() {}, exit() {},
  };
  shell.listening = () => listeners.size;
  return shell;
}

async function openOwnPage({ view = 'tv', couchPlayer } = {}) {
  const page = install({ url: `${svc.origin}/?view=${view}&profile=maple-nora#/settings`, couchPlayer });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?update=${run++}`);
  const find = () => page.screen.querySelectorAll('.setting').find((n) => n.textContent.startsWith('Look for updates'));
  await waitUntil(find, 'the line about updates');
  await waitUntil(() => fresh.build() !== null || !svc.state.versionJson, 'the first look at the version');
  let reloads = 0;
  fresh.setReload(() => { reloads += 1; });
  return { page, line: find(), says: () => find().querySelector('.setting-value').textContent, reloads: () => reloads };
}

test('every view shows the version on the own page, and in our app the number of the app comes first', async () => {
  for (const view of ['tv', 'desktop', 'phone']) assert.equal((await openOwnPage({ view })).says(), `Version 0.7.${RELEASE}`);
  // The first apps called themselves 1.something; everything is 0.something until Couch is out in the open.
  for (const [name, code, says] of [['1.4', 5, '0.4'], ['1.5', 6, '0.5'], ['0.6', 7, '0.6'], ['1.0', 20, '1.0']]) {
    assert.equal((await openOwnPage({ couchPlayer: androidShell(name, code).player })).says(), `Version ${says}.${RELEASE}`);
  }
});

test('looking says so, and then that this is the newest', async () => {
  svc.state.versionJson = { build: 'aaaaaaaaaaaa' };
  const own = await openOwnPage();
  own.line.click();
  assert.equal(own.says(), 'Looking…');
  own.line.click(); // a second press does nothing extra
  await waitUntil(() => own.says() !== 'Looking…', 'the answer');
  assert.equal(own.says(), `Version 0.7.${RELEASE}, the newest`);
  assert.equal(own.reloads(), 0);
});

test('a newer page is fetched at once and opens where the person was', async () => {
  svc.state.versionJson = { build: 'aaaaaaaaaaaa' };
  const own = await openOwnPage();
  svc.state.versionJson = { build: 'bbbbbbbbbbbb', release: 12 };
  own.line.click();
  await waitUntil(() => own.reloads() === 1, 'the new page', 6000);
  assert.equal(own.says(), 'Getting the new version…');
  assert.equal(JSON.parse(own.page.sessionStored.get('couch-fresh-resume')).profileId, 'maple-nora');
});

test('somebody who went on with something else is not disturbed by the new page', async () => {
  svc.state.versionJson = { build: 'aaaaaaaaaaaa' };
  const own = await openOwnPage();
  svc.state.versionJson = { build: 'bbbbbbbbbbbb', release: 12 };
  own.line.click();
  await waitUntil(() => own.says() === 'Getting the new version…', 'the new version');
  own.page.press('Escape');
  await waitMs(1100);
  assert.equal(own.reloads(), 0);
  assert.equal(fresh.pending(), 'bbbbbbbbbbbb', 'it comes by itself at a calm moment');
});

test('without an answer it says that Couch cannot be reached', async () => {
  const own = await openOwnPage();
  svc.state.versionJson = null;
  own.line.click();
  await waitUntil(() => own.says() !== 'Looking…', 'the answer');
  assert.equal(own.says(), 'Can’t reach Couch right now. Try again in a moment.');
});

test('in our app the app itself is looked for first', async () => {
  svc.state.versionJson = { build: 'aaaaaaaaaaaa' };
  const shell = androidShell();
  const own = await openOwnPage({ couchPlayer: shell.player });

  // A newer app: Android takes over, and the page is left alone because the new app brings the new page.
  svc.state.versionJson = { build: 'bbbbbbbbbbbb', release: 12 };
  own.line.click();
  await waitUntil(() => shell.looked === 1, 'the question to the app');
  shell.tell('coming');
  assert.equal(own.says(), 'Getting the new version…');
  shell.tell('ready');
  await waitUntil(() => own.says() === 'A new version is ready', 'the answer');
  assert.equal(own.reloads(), 0);
  assert.equal(shell.listening(), 0, 'nobody listens any longer');

  // No newer app, but a newer page.
  own.line.click();
  await waitUntil(() => shell.looked === 2, 'the second question');
  shell.tell('newest');
  await waitUntil(() => own.reloads() === 1, 'the new page');
});

test('an app that could not look is not called the newest', async () => {
  svc.state.versionJson = { build: 'aaaaaaaaaaaa' };
  const shell = androidShell();
  const own = await openOwnPage({ couchPlayer: shell.player });
  own.line.click();
  await waitUntil(() => shell.looked === 1, 'the question to the app');
  shell.tell('failed');
  await waitUntil(() => own.says() !== 'Looking…', 'the answer');
  assert.equal(own.says(), 'Can’t reach Couch right now. Try again in a moment.');
});

test('every release that changes something gets the next number, and the page carries it', () => {
  const dir = mkdtempSync(join(tmpdir(), 'couch-release-'));
  try {
    mkdirSync(join(dir, 'js'));
    const fill = (text) => {
      writeFileSync(join(dir, 'js', 'version.js'), 'export const RELEASE = 0;\n');
      writeFileSync(join(dir, 'index.html'), text);
    };
    const own = () => readFileSync(join(dir, 'js', 'version.js'), 'utf8');
    fill('one');
    const first = writeVersion(dir, { build: 'aaaaaaaaaaaa' }); // the last release before there were numbers
    assert.equal(first.release, 1);
    assert.equal(own(), 'export const RELEASE = 1;\n');

    fill('one');
    const same = writeVersion(dir, first);
    assert.deepEqual([same.release, same.build], [1, first.build], 'the same page again is no new version');

    fill('two');
    const second = writeVersion(dir, first);
    assert.equal(second.release, 2);
    assert.notEqual(second.build, first.build);
    assert.equal(own(), 'export const RELEASE = 2;\n');
    assert.deepEqual(JSON.parse(readFileSync(join(dir, 'version.json'), 'utf8')), { build: second.build, release: 2 });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
