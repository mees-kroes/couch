// Live TV in a browser that cannot read a channel's playlist itself, such as Firefox: hls.js feeds the video then.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { cpSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { modulePreloads } from '../scripts/preload.mjs';
import { buildFilesManifest } from '../scripts/stamp.mjs';

const siteUrl = new URL('../site/', import.meta.url);
const read = (path) => readFileSync(new URL(path, siteUrl));
const playerCode = read('js/couch-player.js').toString();

const tick = () => new Promise((resolve) => { setImmediate(resolve); });
const ONE = 'https://relay.example/one.m3u8?key=secret';
const TWO = 'https://relay.example/two.m3u8?key=secret';

function pretendVideo({ playsHls = false } = {}) {
  const listeners = {};
  const did = [];
  let src = '';
  return {
    did,
    duration: Infinity,
    currentTime: 0,
    paused: true,
    textTracks: [],
    answer: () => Promise.resolve(),
    get src() { return src; },
    set src(v) { src = v; did.push(`src ${v}`); },
    addEventListener(name, fn) { (listeners[name] ??= []).push(fn); },
    fire(name) { for (const fn of listeners[name] ?? []) fn(); },
    removeAttribute(name) { if (name === 'src') { src = ''; did.push('src away'); } },
    load() { did.push('load'); },
    pause() { did.push('pause'); },
    play() { did.push('play'); return this.answer(); },
    canPlayType: (type) => (playsHls && type === 'application/vnd.apple.mpegurl' ? 'maybe' : ''),
  };
}

// A browser with one video and a head that remembers which scripts were asked for.
function browser({ playsHls = false, feeds = true } = {}) {
  const scripts = [];
  const made = [];
  class Hls {
    constructor(settings) {
      Object.assign(this, { settings, listeners: {}, did: [], isGone: false });
      made.push(this);
    }

    on(name, fn) { this.listeners[name] = fn; }

    loadSource(url) { this.did.push(`source ${url}`); }

    attachMedia(el) { this.media = el; el.src = 'blob:couch'; }

    destroy() { this.isGone = true; this.media?.removeAttribute('src'); }

    fails(data) { this.listeners.hlsError?.('hlsError', data); }
  }
  Hls.Events = { ERROR: 'hlsError' };
  const root = {
    document: {
      createElement: (tag) => ({ tag, addEventListener() {} }),
      head: { appendChild(el) { scripts.push(el); } },
    },
    navigator: { userAgent: 'Mozilla/5.0 (X11; Linux x86_64; rv:162.0) Gecko/20100101 Firefox/162.0' },
  };
  if (feeds !== null) root.MediaSource = { isTypeSupported: (type) => feeds && /^video\/mp4; codecs="avc1\.[^"]+,mp4a\.40\.2"$/.test(type) };
  new Function('window', playerCode)(root);
  const video = pretendVideo({ playsHls });
  const player = root.CouchBridge.createHtml5Player(video);
  const heard = [];
  for (const name of ['error', 'ended']) player.on(name, (p) => heard.push([name, p]));
  return {
    root, scripts, made, video, player, heard,
    async arrives(at = scripts.length - 1) { root.Hls = Hls; scripts[at].onload(); await tick(); },
    async staysAway(at = scripts.length - 1) { scripts[at].onerror(); await tick(); },
    channel: (url) => player.load({ url, isLive: true, autoplay: true }),
  };
}

test('a browser says that it plays channels when it reads the playlist itself or can be fed', () => {
  assert.equal(browser({ playsHls: true, feeds: null }).player.canPlayLive(), true);
  assert.equal(browser().player.canPlayLive(), true);
  assert.equal(browser({ feeds: false }).player.canPlayLive(), false, 'no H.264 and AAC to feed');
  assert.equal(browser({ feeds: null }).player.canPlayLive(), false);
});

test('a browser that reads the playlist itself gets the address, and fetches nothing extra', async () => {
  const b = browser({ playsHls: true });
  b.channel(ONE);
  await tick();
  assert.deepEqual(b.video.did, [`src ${ONE}`, 'load', 'play']);
  assert.equal(b.scripts.length, 0);
});

test('another browser fetches hls.js with the first channel, once, and never gets the address of the playlist itself', async () => {
  const b = browser();
  assert.equal(b.scripts.length, 0, 'not before there is a channel');
  b.channel(ONE);
  assert.deepEqual(b.scripts.map((s) => s.src), ['vendor/hls.min.js']);
  assert.deepEqual(b.video.did.filter((d) => d === 'play'), [], 'nothing to play yet');
  await b.arrives();
  assert.equal(b.made.length, 1);
  assert.deepEqual(b.made[0].did, [`source ${ONE}`]);
  assert.equal(b.made[0].media, b.video);
  assert.equal(b.video.did.at(-1), 'play');
  assert.ok(!b.video.did.some((d) => d.includes(ONE)));
  assert.equal(b.made[0].settings.liveDurationInfinity, true, 'a channel has no end; a line without a picture has');
  assert.equal(b.made[0].settings.ignorePlaylistParsingErrors, true, 'a relay gives a piece another address each time');
  assert.equal(b.made[0].settings.enableWorker, false, 'the rules of the page allow no worker made on the spot');

  b.channel(TWO);
  await tick();
  assert.equal(b.scripts.length, 1);
  assert.equal(b.made.length, 2);
  assert.equal(b.made[0].isGone, true, 'a provider often allows one stream at a time');
  assert.deepEqual(b.made[1].did, [`source ${TWO}`]);
});

test('stopping lets go of the channel at once, also while hls.js is still on its way', async () => {
  const b = browser();
  b.channel(ONE);
  b.player.stop();
  await b.arrives();
  assert.equal(b.made.length, 0);
  b.channel(ONE);
  await tick();
  assert.equal(b.made.length, 1);
  b.player.stop();
  assert.equal(b.made[0].isGone, true);
  assert.equal(b.video.src, '');
});

test('zapping while hls.js is on its way opens only the last channel', async () => {
  const b = browser();
  b.channel(ONE);
  b.channel(TWO);
  await b.arrives();
  assert.deepEqual(b.made.map((h) => h.did), [[`source ${TWO}`]]);
});

test('a movie after a channel goes to the video itself', async () => {
  const b = browser();
  b.channel(ONE);
  await b.arrives();
  b.player.load({ url: 'https://relay.example/film.mkv' });
  assert.equal(b.made[0].isGone, true);
  assert.equal(b.video.src, 'https://relay.example/film.mkv');
});

test('only what hls.js cannot get over is an error, and it says what without the address', async () => {
  const b = browser();
  b.channel(ONE);
  await b.arrives();
  b.made[0].fails({ fatal: false, type: 'networkError', details: 'fragLoadError', response: { code: 503 } });
  assert.deepEqual(b.heard, []);
  b.made[0].fails({ fatal: true, type: 'networkError', details: 'manifestLoadError', response: { code: 403, url: ONE }, error: new Error(`no ${ONE}`) });
  assert.deepEqual(b.heard.map(([name, p]) => [name, p.code]), [['error', 'HLS_manifestLoadError_403']]);
  assert.ok(!JSON.stringify(b.heard).includes('secret'));
  assert.equal(b.made[0].isGone, true, 'it does not go on by itself');
  b.made[0].fails({ fatal: true, type: 'mediaError', details: 'bufferAppendError' });
  assert.equal(b.heard.length, 1);

  b.channel(TWO);
  await tick();
  b.made[1].fails({ fatal: true, type: 'mediaError', details: 'bufferAppendError' });
  assert.equal(b.heard.at(-1)[1].code, 'HLS_bufferAppendError');
});

test('a channel holds on while the internet is gone for a moment, and lets go of what is refused', async () => {
  const b = browser();
  b.channel(ONE);
  await b.arrives();
  for (const policy of [b.made[0].settings.playlistLoadPolicy, b.made[0].settings.fragLoadPolicy]) {
    const { errorRetry } = policy.default;
    const again = (count, answer, isWise) => errorRetry.shouldRetry(errorRetry, count, false, answer, isWise);
    assert.equal(again(0, { code: 0 }, false), true, 'no answer at all');
    assert.equal(again(5, undefined, false), true);
    assert.equal(again(6, { code: 0 }, false), false, 'but not for ever');
    assert.equal(again(0, { code: 404 }, false), false);
    assert.equal(again(0, { code: 503 }, true), true, 'what hls.js tries again by itself stays');
  }
});

test('without hls.js there is an error, and the next channel asks for it again', async () => {
  const b = browser();
  b.channel(ONE);
  await b.staysAway();
  assert.deepEqual(b.heard.map(([name, p]) => [name, p.code]), [['error', 'HLS_MISSING']]);
  b.channel(TWO);
  assert.equal(b.scripts.length, 2);
  await b.arrives();
  assert.deepEqual(b.made.map((h) => h.did), [[`source ${TWO}`]]);
});

test('a browser that does not let a channel start by itself says so; a channel that was left does not', async () => {
  const b = browser();
  const refuse = (name) => () => Promise.reject(Object.assign(new Error('no'), { name }));
  b.video.answer = refuse('NotAllowedError');
  b.channel(ONE);
  await b.arrives();
  await tick();
  assert.deepEqual(b.heard.map(([, p]) => p.code), ['AUTOPLAY_BLOCKED']);
  b.heard.length = 0;
  b.video.answer = refuse('AbortError');
  b.channel(TWO);
  await tick();
  await tick();
  assert.deepEqual(b.heard, []);
});

test('hls.js is the file its makers published, with its licence, and only a browser that needs it gets it', () => {
  const file = read('vendor/hls.min.js');
  // Version 1.7.5, the same bytes at npm (dist/hls.min.js) and with the release on GitHub.
  assert.equal(createHash('sha256').update(file).digest('hex'), '99a4302fc2142d36c221ab34a88a0804efe1f4670b4420da8e2a712f4f77d85a');
  assert.match(read('vendor/hls.LICENSE').toString(), /Apache License, Version 2\.0/);
  assert.match(read('vendor/Apache-2.0.txt').toString(), /^\s+Apache License\n\s+Version 2\.0, January 2004\n[\s\S]+END OF TERMS AND CONDITIONS/, 'whoever gets the library gets the whole licence too');
  assert.ok(!modulePreloads().some((f) => f.includes('vendor')));
  assert.ok(!/vendor/.test(read('index.html').toString()));
  const dir = mkdtempSync(join(tmpdir(), 'couch-files-'));
  try {
    for (const part of ['index.html', 'js', 'vendor']) cpSync(new URL(part, siteUrl), join(dir, part), { recursive: true });
    const { files } = buildFilesManifest(dir, { release: 1, build: 'x' });
    assert.ok(files.length > 10);
    assert.ok(!files.some((f) => f.path.includes('vendor')), 'the app keeps a copy of the page, and plays channels itself');
  } finally {
    rmSync(dir, { recursive: true });
  }
});
