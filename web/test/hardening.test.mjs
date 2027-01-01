// Pre-internet hardening tests:
// 1. Play/channel/download URL scheme validation (http:/https: only) + download rel="noopener noreferrer"
// 2. Token-carrying requests restricted strictly to /api/ or /img/ (no // or scheme)
// 3. 503 not_ready on title page retries after Retry-After at most 3 times without dropping; only 404 unknown_title drops
// 4. Code screen says "That code isn't right" only for wrong_code; unreachable message for 421, 5xx, no connection, etc.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { FAMILY_CODE, startFakeService } from './fake-service.mjs';
import { downloadInShell, loadInPlayer, resetBridge, safePlayUrl } from '../site/js/bridge.js';
import { resetLanguages } from '../site/js/language.js';
import { apiUrl, isOwnServicePath, resetServiceSource, source } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, timeout = 3000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    if (fn()) return;
    await waitMs(10);
  }
  throw new Error('timed out waiting for condition');
}

function makeFakePlayer({ platform = 'web', canPlayLive = true, withDownload = false } = {}) {
  const listeners = new Map();
  const calls = { load: [], stop: [], download: [] };
  const player = {
    platform,
    calls,
    abilities: () => ({ containers: ['mkv', 'mp4'], video: ['h264'], audio: ['aac'], inside_subtitles: [], hdr: false, height: 1080 }),
    canPlayLive: () => canPlayLive,
    load(opts) { calls.load.push(opts); },
    play() {},
    pause() {},
    seek() {},
    stop() { calls.stop.push(true); },
    setAudioTrack() {},
    setSubtitleTrack() {},
    setVolume() {},
    setMuted() {},
    on(event, fn) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(fn);
      return () => listeners.get(event)?.delete(fn);
    },
    emit(event, payload = {}) {
      for (const fn of [...(listeners.get(event) ?? [])]) fn(payload);
    },
  };
  if (withDownload) player.download = (url, name) => { calls.download.push({ url, name }); };
  return player;
}

let svc;
let run = 0;

before(async () => {
  svc = await startFakeService();
});

after(async () => {
  await svc.close();
});

beforeEach(() => {
  svc.state.resetMutable();
  svc.state.requests.length = 0;
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  resetBridge();
  resetLanguages();
  resetServiceSource();
  store.clearProfiles();
  Object.assign(store, { query: '', genre: null, quality: null, unattended: 0, wishes: 0 });
  delete globalThis.CouchAndroid;
});

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: svc.state.imagesPrefix })]];
}

async function openApp(path, { storedEntries = [], couchPlayer, couchBase } = {}) {
  const page = install({ url: `${svc.origin}${path}`, couchPlayer, couchBase });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?hard=${run++}`);
  return page;
}

test('1. Play, channel, browser download and shell URLs allow only http:/https: and download link sets rel="noopener noreferrer"', async () => {
  // Shared validator unit checks
  assert.equal(safePlayUrl('https://cdn.example/video.mkv'), 'https://cdn.example/video.mkv');
  assert.equal(safePlayUrl('http://192.168.1.5:8080/live/1.m3u8'), 'http://192.168.1.5:8080/live/1.m3u8');
  for (const bad of [
    'javascript:alert(1)',
    '  JAVASCRIPT:alert(1)',
    'data:text/html,<script>alert(1)</script>',
    'file:///etc/passwd',
    'blob:https://cdn.example/123',
    'intent://evil#Intent;end',
    '//cdn.example/video.mkv',
    '/api/stream/1',
    '',
    null,
    undefined,
  ]) {
    assert.equal(safePlayUrl(bad), null, `reject ${String(bad)}`);
  }

  // Shell guards: loadInPlayer & downloadInShell reject non-http(s) URLs outright.
  const shellPlayer = makeFakePlayer({ platform: 'android', withDownload: true });
  install({ url: `${svc.origin}/?view=phone`, couchPlayer: shellPlayer });
  const androidCalls = [];
  globalThis.CouchAndroid = { download: (u, n) => androidCalls.push({ u, n }) };
  assert.equal(loadInPlayer(shellPlayer, { url: 'javascript:alert(1)' }), false);
  assert.equal(loadInPlayer(shellPlayer, { url: 'file:///etc/passwd' }), false);
  assert.equal(downloadInShell('javascript:alert(1)', 'film'), false);
  assert.equal(downloadInShell('content://secret/file', 'film'), false);
  assert.equal(shellPlayer.calls.load.length, 0);
  assert.equal(shellPlayer.calls.download.length, 0);
  assert.equal(androidCalls.length, 0);
  assert.equal(downloadInShell('https://cdn.example/ok.mkv', 'film'), true);
  assert.equal(shellPlayer.calls.download.length, 1);
  delete globalThis.CouchAndroid;

  // Film playback with bad stream address -> never calls CouchPlayer.load; shows player.broken message.
  svc.state.streamOverride = 'javascript:alert(1)';
  const player1 = makeFakePlayer({ platform: 'tizen' });
  const filmPage = await openApp('/?view=tv#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: player1 });
  await waitUntil(() => filmPage.screen.querySelector('.loading-wish')?.textContent === 'This video isn’t playing.');
  assert.equal(player1.calls.load.length, 0, 'shell player never loaded javascript: URL');

  // Live TV channel playback with bad stream address -> never calls CouchPlayer.load; shows player.broken message.
  svc.state.hasLiveTv = true;
  svc.state.liveStreamOverride = 'file:///etc/passwd';
  const player2 = makeFakePlayer({ platform: 'web', canPlayLive: true });
  const livePage = await openApp('/?view=desktop#/channel/ch-no-logo', { storedEntries: deviceEntries('maple'), couchPlayer: player2 });
  await waitUntil(() => livePage.screen.querySelector('.live-error')?.textContent === 'This video isn’t playing.');
  assert.equal(player2.calls.load.length, 0, 'live player never loaded file: URL');

  // Browser download with valid https: URL -> hidden <a> has rel="noopener noreferrer".
  svc.state.streamOverride = null;
  const desk = await openApp('/?view=desktop#/title/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: makeFakePlayer({ platform: 'web' }) });
  await waitUntil(() => desk.screen.querySelector('.btn-download'));
  const clicked = [];
  const origAppend = document.body.append.bind(document.body);
  document.body.append = (...kids) => {
    for (const k of kids) {
      if (k.tagName === 'A') {
        const origClick = k.click.bind(k);
        k.click = () => { clicked.push({ href: k.getAttribute('href'), rel: k.getAttribute('rel') }); origClick(); };
      }
    }
    return origAppend(...kids);
  };
  desk.screen.querySelector('.btn-download').click();
  await waitUntil(() => clicked.length === 1);
  assert.equal(clicked[0].rel, 'noopener noreferrer');

  // Browser download with non-http(s) URL -> never clicks <a>; shows player.broken notice.
  svc.state.streamOverride = 'data:text/html,<script>alert(1)</script>';
  const badDesk = await openApp('/?view=desktop#/title/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: makeFakePlayer({ platform: 'web' }) });
  await waitUntil(() => badDesk.screen.querySelector('.btn-download'));
  const badClicks = [];
  const origAppend2 = document.body.append.bind(document.body);
  document.body.append = (...kids) => {
    for (const k of kids) {
      if (k.tagName === 'A') {
        const origClick = k.click.bind(k);
        k.click = () => { badClicks.push(k.getAttribute('href')); origClick(); };
      }
    }
    return origAppend2(...kids);
  };
  badDesk.screen.querySelector('.btn-download').click();
  await waitUntil(() => badDesk.screen.querySelector('.notice')?.textContent === 'This video isn’t playing.');
  assert.equal(badClicks.length, 0, 'no download link clicked for data: URL');

  // Shell download with non-http(s) URL -> never calls CouchPlayer.download; shows player.broken notice.
  const shellDl = makeFakePlayer({ platform: 'android', withDownload: true });
  const badPhone = await openApp('/?view=phone#/title/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: shellDl });
  await waitUntil(() => badPhone.screen.querySelector('.btn-download'));
  badPhone.screen.querySelector('.btn-download').click();
  await waitUntil(() => badPhone.screen.querySelector('.notice')?.textContent === 'This video isn’t playing.');
  assert.equal(shellDl.calls.download.length, 0, 'shell download never called for data: URL');
});

test('2. source.subtitle() and every token-carrying request allow only /api/ or /img/ on our own service (no // or scheme)', async () => {
  // Unit checks for isOwnServicePath & apiUrl
  install({ url: `${svc.origin}/` });
  assert.equal(isOwnServicePath('/api/subtitles/abc123'), true);
  assert.equal(isOwnServicePath('/img/0011/card/a.jpg'), true);
  assert.equal(apiUrl('/api/subtitles/abc123'), `${svc.origin}/api/subtitles/abc123`);
  assert.equal(apiUrl('/img/0011/card/a.jpg'), `${svc.origin}/img/0011/card/a.jpg`);

  const badPaths = [
    'https://evil.example/api/sub.vtt',
    'http://evil.example/sub.vtt',
    '//evil.example/api/sub.vtt',
    '//evil.example/img/a.jpg',
    '/other/path',
    'api/subtitles/abc123',
    '/api/../secret',
    '/img/../../etc/passwd',
    '/api/subtitles/https://evil.example/x',
    '/api/subtitles/http:evil',
    '/api/sub\\@evil.example',
    'javascript:alert(1)',
    'data:text/vtt,WEBVTT',
    '',
    null,
  ];
  for (const bad of badPaths) {
    assert.equal(isOwnServicePath(bad), false, `reject ${String(bad)}`);
    assert.equal(apiUrl(bad), null, `apiUrl null for ${String(bad)}`);
  }

  // Intercept globalThis.fetch to prove ZERO requests are sent when source.subtitle() gets any disallowed URL.
  const page = await openApp('/?view=desktop', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => page.screen.querySelectorAll('.person').length === 2);

  const realFetch = globalThis.fetch;
  const fetchedUrls = [];
  globalThis.fetch = (input, init) => {
    fetchedUrls.push({ url: String(input), auth: init?.headers?.Authorization ?? null });
    return realFetch(input, init);
  };
  try {
    for (const bad of badPaths) {
      const res = await source.subtitle(bad);
      assert.equal(res.ok, false);
      assert.equal(res.wrong, true);
    }
    assert.equal(fetchedUrls.length, 0, 'no fetch at all for disallowed subtitle URLs');

    // Valid /api/subtitles/... DOES fetch from own service with Bearer token.
    const okRes = await source.subtitle('/api/subtitles/sub-en-good');
    assert.equal(okRes.ok, true);
    assert.equal(fetchedUrls.length, 1);
    assert.equal(fetchedUrls[0].url, `${svc.origin}/api/subtitles/sub-en-good`);
    assert.match(fetchedUrls[0].auth, /^Bearer /);

    // End-to-end via Player: evil external subtitle URL is skipped without any fetch, and next valid subtitle loads.
    fetchedUrls.length = 0;
    svc.state.subtitleUrlOverride = 'https://evil.example/steal-token.vtt';
    const player = makeFakePlayer({ platform: 'web' });
    const playPage = await openApp('/?view=desktop#/play/movie-2001', { storedEntries: deviceEntries('maple'), couchPlayer: player });
    await waitUntil(() => player.calls.load.length === 1);
    player.emit('state', { state: 'playing' });
    player.emit('time', { currentTime: 2, duration: 3600 });
    await waitUntil(() => playPage.screen.querySelector('.player-words')?.textContent.includes('First line & bold'));
    assert.ok(!fetchedUrls.some((f) => f.url.includes('evil.example')), 'evil host never fetched');
    assert.ok(fetchedUrls.some((f) => f.url === `${svc.origin}/api/subtitles/sub-en-good`), 'fell through to valid own-service subtitle');

    // Packaged shell with window.COUCH_BASE still blocks off-origin URLs and permits /api/.
    fetchedUrls.length = 0;
    install({ url: 'file:///app/index.html', couchBase: svc.origin });
    const blockedBase = await source.subtitle('https://evil.example/api/sub.vtt');
    assert.equal(blockedBase.ok, false);
    assert.equal(fetchedUrls.length, 0);
    const okBase = await source.subtitle('/api/subtitles/sub-en-good');
    assert.equal(okBase.ok, true);
    assert.equal(fetchedUrls.length, 1);
    assert.equal(fetchedUrls[0].url, `${svc.origin}/api/subtitles/sub-en-good`);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('3. 503 not_ready on a title page retries after Retry-After at most 3 times without dropping; only 404 unknown_title drops', async () => {
  // Capture retry delays cleanly without slowing down the test suite.
  const delays = [];
  const origSetTimeout = globalThis.setTimeout;
  const scheduled = [];

  // Part A: desktop title page gets 503 not_ready (Retry-After: 4) twice, then 200 OK on retry #2.
  const homePage = await openApp('/?view=desktop#/home', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => homePage.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2001'));
  const homeCacheEntries = [...homePage.stored.entries()];

  svc.state.titleNotReady.set('movie-2001', { remaining: 2, retryAfter: 4 });
  globalThis.setTimeout = (fn, ms, ...args) => {
    if (ms === 4000) {
      delays.push(ms);
      const t = origSetTimeout(fn, 15, ...args);
      t.unref();
      scheduled.push(t);
      return t;
    }
    const t = origSetTimeout(fn, ms, ...args);
    t.unref();
    return t;
  };
  try {
    const titlePage = await openApp('/?view=desktop#/title/movie-2001', { storedEntries: homeCacheEntries });
    // Shows partial page while retrying; cast arrives once 3rd call (retry #2) returns 200 OK.
    await waitUntil(() => titlePage.screen.textContent.includes('Bram Vermeer'));
    const titleReqs = svc.state.requests.filter((r) => r.path === '/api/title/movie-2001');
    assert.equal(titleReqs.length, 3, 'initial + 2 retries');
    assert.deepEqual(delays, [4000, 4000], 'followed Retry-After: 4 header');
    assert.equal(titlePage.screen.querySelector('.away-bar'), null, '503 not_ready does not show away bar');
  } finally {
    globalThis.setTimeout = origSetTimeout;
  }

  // Part B: TV and phone title pages stay on 503 not_ready forever -> stop after at most 3 retries (4 calls total), never drop title from rows!
  for (const view of ['tv', 'phone']) {
    svc.state.requests.length = 0;
    svc.state.titleNotReady.set('movie-2004', { remaining: 99, retryAfter: 7 });
    const retryDelays = [];
    globalThis.setTimeout = (fn, ms, ...args) => {
      if (ms === 7000) {
        retryDelays.push(ms);
        const t = origSetTimeout(fn, 10, ...args);
        t.unref();
        return t;
      }
      const t = origSetTimeout(fn, ms, ...args);
      t.unref();
      return t;
    };
    try {
      const p = await openApp(`/?view=${view}#/home`, { storedEntries: homeCacheEntries });
      await waitUntil(() => p.screen.querySelectorAll('.card').some((c) => c.dataset.id === 'movie-2004'));
      p.screen.querySelectorAll('.card').find((c) => c.dataset.id === 'movie-2004').click();
      await waitUntil(() => svc.state.requests.filter((r) => r.path === '/api/title/movie-2004').length === 4);
      await waitMs(80);
      assert.equal(svc.state.requests.filter((r) => r.path === '/api/title/movie-2004').length, 4, `${view}: initial + at most 3 retries`);
      assert.deepEqual(retryDelays, [7000, 7000, 7000], `${view}: followed Retry-After: 7 three times`);
      // Title is still in Home rows (not dropped!) and still on title page showing what it has.
      const cachedHome = source.cachedHome('maple-nora');
      assert.ok(cachedHome.rows.some((r) => r.items.some((t) => t.id === 'movie-2004')), `${view}: title kept in Home rows`);
      assert.ok(p.screen.querySelector('.logo') || p.screen.textContent.includes('Salt and Cedar'), `${view}: stayed on title page showing what it has`);
    } finally {
      globalThis.setTimeout = origSetTimeout;
    }
  }

  // Part C: 404 with non-unknown_title error does NOT drop the title.
  svc.state.titleNotReady.clear();
  svc.state.titleError.set('movie-2001', { status: 404, error: 'unknown_call' });
  const other404 = await openApp('/?view=desktop#/title/movie-2001', { storedEntries: homeCacheEntries });
  await waitUntil(() => svc.state.requests.some((r) => r.path === '/api/title/movie-2001'));
  await waitMs(30);
  assert.ok(source.cachedHome('maple-nora').rows.some((r) => r.items.some((t) => t.id === 'movie-2001')), 'non-unknown_title 404 does not drop title');
  assert.ok(other404.screen.querySelector('.desk-title'), 'stayed on title page for non-unknown_title 404');

  // Part D: 404 unknown_title DOES drop the title from rows and navigates away.
  svc.state.titleError.clear();
  svc.state.dropTitles.add('movie-2001');
  const unknown404 = await openApp('/?view=desktop#/title/movie-2001', { storedEntries: homeCacheEntries });
  // Before its first drawing a page has no title either, so "no title on the screen" alone says nothing yet.
  const stillInRows = () => source.cachedHome('maple-nora').rows.some((r) => r.items.some((t) => t.id === 'movie-2001'));
  await waitUntil(() => !stillInRows() && !unknown404.screen.querySelector('.desk-title'));
  assert.ok(!stillInRows(), '404 unknown_title drops stale title from rows');
});

test('4. Code screen says "That code isn’t right" only for wrong_code; unreachable message for 421, 5xx, no connection, etc.', async () => {
  const OFFLINE = 'Can’t reach Couch right now. Try again in a moment.';
  const WRONG = 'That code isn’t right. Check it and try again.';

  const submitCode = async (view, code) => {
    const page = await openApp(`/?view=${view}`);
    const input = page.screen.querySelector(view === 'tv' ? '.tv-field-input' : '.connect-input');
    input.value = code;
    input.fire('input');
    await waitUntil(() => page.screen.querySelector('.connect-note').textContent.length > 0);
    return page.screen.querySelector('.connect-note').textContent;
  };

  // 403 wrong_code -> "That code isn’t right..."
  assert.equal(await submitCode('desktop', 'ABCDEFGH'), WRONG);
  assert.equal(await submitCode('tv', 'ABCDEFGH'), WRONG);

  // 421 Misdirected Request (plain text / proxy) -> unreachable message, NOT wrong code!
  svc.state.connectResponse = { status: 421, rawBody: 'Misdirected Request' };
  assert.equal(await submitCode('desktop', FAMILY_CODE), OFFLINE);
  assert.equal(await submitCode('tv', FAMILY_CODE), OFFLINE);

  // 502 / 503 / 500 -> unreachable message
  svc.state.connectResponse = { status: 502, rawBody: 'Bad Gateway' };
  assert.equal(await submitCode('desktop', FAMILY_CODE), OFFLINE);
  svc.state.connectResponse = { status: 503, body: { error: 'not_ready' } };
  assert.equal(await submitCode('tv', FAMILY_CODE), OFFLINE);

  // 403 with another error (not wrong_code) -> unreachable message
  svc.state.connectResponse = { status: 403, body: { error: 'forbidden' } };
  assert.equal(await submitCode('desktop', FAMILY_CODE), OFFLINE);

  // 200 HTML captive portal (no token) -> unreachable message
  svc.state.connectResponse = { status: 200, rawBody: '<html>sign in</html>' };
  assert.equal(await submitCode('desktop', FAMILY_CODE), OFFLINE);

  // Network drop (no connection) -> unreachable message
  svc.state.connectResponse = null;
  svc.state.awayNetworkDrop = true;
  assert.equal(await submitCode('desktop', FAMILY_CODE), OFFLINE);
  assert.equal(await submitCode('tv', FAMILY_CODE), OFFLINE);
});
