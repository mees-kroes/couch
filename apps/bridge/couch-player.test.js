'use strict';

var fs = require('fs');
var path = require('path');
var vm = require('vm');
var assert = require('assert');

var bridgePath = path.join(__dirname, 'couch-player.js');
var bridgeCode = fs.readFileSync(bridgePath, 'utf8');

var passed = 0;
function check(name, cond) {
  if (!cond) throw new Error('FAIL: ' + name);
  passed += 1;
}

function makeFakeVideo(asyncPlay) {
  var listeners = {};
  var attrs = {};
  var el = {
    src: '',
    preload: '',
    currentTime: 0,
    duration: 7200,
    readyState: 0,
    seeking: false,
    paused: true,
    ended: false,
    error: null,
    volume: 1,
    muted: false,
    playsInline: false,
    style: {},
    parentNode: null,
    nextSibling: null,
    buffered: { length: 0, start: function () { return 0; }, end: function () { return 0; } },
    playCalls: 0,
    pauseCalls: 0,
    pendingPlayResolve: null,
    addEventListener: function (ev, fn) {
      if (!listeners[ev]) listeners[ev] = [];
      listeners[ev].push(fn);
    },
    emit: function (ev) {
      var list = listeners[ev] || [];
      for (var i = 0; i < list.length; i++) list[i]();
    },
    setAttribute: function (k, v) { attrs[k] = String(v); },
    removeAttribute: function (k) { delete attrs[k]; if (k === 'src') el.src = ''; },
    load: function () {},
    play: function () {
      el.playCalls += 1;
      el.paused = false;
      if (asyncPlay) {
        return new Promise(function (resolve) {
          el.pendingPlayResolve = resolve;
        });
      }
      return undefined;
    },
    pause: function () {
      el.pauseCalls += 1;
      el.paused = true;
    },
  };
  return el;
}

function createHarness(asyncPlay) {
  var created = [];
  var parent = {
    children: [],
    insertBefore: function (node, ref) {
      var idx = parent.children.indexOf(node);
      if (idx >= 0) parent.children.splice(idx, 1);
      var refIdx = parent.children.indexOf(ref);
      if (refIdx >= 0) parent.children.splice(refIdx, 0, node);
      else parent.children.push(node);
      node.parentNode = parent;
    },
    removeChild: function (node) {
      var idx = parent.children.indexOf(node);
      if (idx >= 0) parent.children.splice(idx, 1);
      node.parentNode = null;
    },
  };
  var initialVideo = makeFakeVideo(asyncPlay);
  parent.children.push(initialVideo);
  initialVideo.parentNode = parent;

  var sandbox = {
    console: console,
    setTimeout: setTimeout,
    clearTimeout: clearTimeout,
    navigator: { userAgent: 'Mozilla/5.0 (X11; Linux x86_64) Chrome/120.0.0.0' },
    document: {
      createElement: function (tag) {
        assert.strictEqual(tag, 'video');
        var v = makeFakeVideo(asyncPlay);
        created.push(v);
        return v;
      },
    },
  };
  sandbox.window = sandbox;
  vm.runInNewContext(bridgeCode, sandbox, { filename: 'couch-player.js' });
  var player = sandbox.CouchBridge.connect({ video: initialVideo });
  return { player: player, initialVideo: initialVideo, created: created };
}

function run() {
  // 1. Strict ES5 parse check (Tizen 2018 / Chromium 56) using acorn if installed in ../compat
  var acornPath = path.join(__dirname, '..', 'compat', 'node_modules', 'acorn');
  if (fs.existsSync(acornPath)) {
    var acorn = require(acornPath);
    acorn.parse(bridgeCode, { ecmaVersion: 5 });
    check('couch-player.js parses as strict ES5', true);
  }

  // 2. warm({url: B, startTime: 100}) -> ready -> load({url: B, startTime: 0}) seeks back to 0
  var h1 = createHarness(false);
  h1.player.warm({ url: 'https://c/b.mp4', startTime: 100 });
  var spare1 = h1.created[0];
  spare1.readyState = 4;
  spare1.emit('loadedmetadata');
  check('warm seeks spare to 100 s', spare1.currentTime === 100);
  h1.player.load({ url: 'https://c/b.mp4', startTime: 0, autoplay: false });
  check('load(startTime: 0) reusing warmed spare seeks back to 0 s', h1.player.element.currentTime === 0);

  // Also when startTime is omitted on load({url: B})
  var h2 = createHarness(false);
  h2.player.warm({ url: 'https://c/b.mp4', startTime: 100 });
  var spare2 = h2.created[0];
  spare2.readyState = 4;
  spare2.emit('loadedmetadata');
  h2.player.load({ url: 'https://c/b.mp4', autoplay: false });
  check('load(omitted startTime) reusing warmed spare seeks back to 0 s', h2.player.element.currentTime === 0);

  // A live channel without a picture is a short finished clip: it ends at once
  var hLive = createHarness(false);
  var heardLive = [];
  hLive.player.on('ended', function () { heardLive.push('ended'); });
  hLive.player.on('state', function (e) { heardLive.push(e.state); });
  hLive.player.load({ url: 'https://c/empty.m3u8', isLive: true });
  hLive.initialVideo.duration = 15;
  hLive.initialVideo.emit('loadedmetadata');
  check('an empty channel ends at once', heardLive.join(' ') === 'loading ended ended');
  heardLive.length = 0;
  hLive.player.load({ url: 'https://c/real.m3u8', isLive: true });
  hLive.initialVideo.duration = Infinity;
  hLive.initialVideo.emit('loadedmetadata');
  check('a channel that goes on plays', heardLive.join(' ') === 'loading ready');

  // 3. swap({url: B, autoplay: true}) while idle plays (sync play)
  var h3 = createHarness(false);
  var events3 = [];
  h3.player.on('swapped', function (e) { events3.push(['swapped', e]); });
  h3.player.on('state', function (e) { events3.push(['state', e.state]); });
  h3.player.swap({ url: 'https://c/b.mp4', autoplay: true });
  var spare3 = h3.created[0];
  spare3.readyState = 4;
  spare3.emit('loadedmetadata');
  spare3.emit('canplay');
  check('swap while idle with autoplay=true (sync) starts playing',
    spare3.playCalls === 1 && h3.player.getState().state === 'playing' && !h3.player.getState().paused);

  // swap while idle with autoplay=false stays paused
  var h4 = createHarness(false);
  h4.player.swap({ url: 'https://c/b.mp4', autoplay: false });
  var spare4 = h4.created[0];
  spare4.readyState = 4;
  spare4.emit('loadedmetadata');
  spare4.emit('canplay');
  check('swap while idle with autoplay=false stays paused',
    spare4.playCalls === 0 && h4.player.getState().state === 'paused' && h4.player.getState().paused);

  // swap while idle with async Promise play() (real browsers) stays playing after promise resolves
  var h5 = createHarness(true);
  h5.player.swap({ url: 'https://c/b.mp4', autoplay: true });
  var spare5 = h5.created[0];
  spare5.pauseCalls = 0;
  spare5.readyState = 4;
  spare5.emit('loadedmetadata');
  spare5.emit('canplay');
  check('swap while idle with async play() calls play()', spare5.playCalls === 1 && typeof spare5.pendingPlayResolve === 'function');
  spare5.pendingPlayResolve();

  // swap while idle with async Promise play(), user pauses before promise resolves -> stays paused
  var h6 = createHarness(true);
  h6.player.swap({ url: 'https://c/b.mp4', autoplay: true });
  var spare6 = h6.created[0];
  spare6.pauseCalls = 0;
  spare6.readyState = 4;
  spare6.emit('loadedmetadata');
  spare6.emit('canplay');
  h6.player.pause();
  spare6.pendingPlayResolve();

  return Promise.resolve().then(function () {
    check('swap while idle with async Promise play() commits playing',
      h5.player.getState().state === 'playing' && !h5.player.getState().paused && spare5.pauseCalls === 0);
    check('swap while idle paused before async play() resolves commits paused',
      h6.player.getState().state === 'paused' && h6.player.getState().paused && spare6.pauseCalls === 1);
    console.log('ALL ' + passed + ' BRIDGE JS UNIT TESTS PASSED.');
  });
}

run().catch(function (err) {
  console.error(err && err.stack ? err.stack : err);
  process.exit(1);
});
