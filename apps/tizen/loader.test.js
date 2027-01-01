'use strict';

var test = require('node:test');
var assert = require('node:assert/strict');
var fs = require('node:fs');
var path = require('node:path');
var vm = require('node:vm');

var loaderPath = path.join(__dirname, 'loader.js');
var loaderCode = fs.readFileSync(loaderPath, 'utf8');

function loadShell() {
  var elements = {};
  function makeEl(id) {
    return {
      id: id,
      hidden: false,
      textContent: '',
      value: '',
      classList: { toggle: function () {} },
      addEventListener: function () {},
      focus: function () {},
      blur: function () {},
      click: function () {},
    };
  }
  var doc = {
    activeElement: null,
    documentElement: { setAttribute: function () {} },
    head: { appendChild: function () {} },
    getElementById: function (id) {
      if (!elements[id]) elements[id] = makeEl(id);
      return elements[id];
    },
    addEventListener: function () {},
    createElement: function () { return makeEl(''); },
  };
  var store = {};
  var storage = {
    getItem: function (k) { return Object.prototype.hasOwnProperty.call(store, k) ? store[k] : null; },
    setItem: function (k, v) { store[k] = String(v); },
    removeItem: function (k) { delete store[k]; },
  };
  var sandbox = {
    console: console,
    URL: URL,
    document: doc,
    localStorage: storage,
    sessionStorage: storage,
    navigator: { languages: ['en'], language: 'en', userAgent: '' },
    location: { search: '', reload: function () {} },
    setTimeout: setTimeout,
    clearTimeout: clearTimeout,
  };
  sandbox.window = sandbox;
  vm.runInNewContext(loaderCode, sandbox, { filename: 'loader.js' });
  return sandbox.CouchShell;
}

var shell = loadShell();

test('tizen/loader.js parses as strict ES5 for Chromium 56', function () {
  var acornPath = path.join(__dirname, '..', 'compat', 'node_modules', 'acorn');
  if (fs.existsSync(acornPath)) {
    var acorn = require(acornPath);
    acorn.parse(loaderCode, { ecmaVersion: 5 });
  }
});

test('bare public names try https only and never fall back to http', function () {
  var publicAddresses = [
    'couch.example.org',
    'couch.example.org:8443',
    'couch.example.org/app',
    '1.2.3.4',
    '172.15.255.255',
    '172.32.0.1',
    '192.169.0.1',
    '100.63.255.255',
    '100.128.0.1',
    '10.example.org',
    '192.168.1.1.example.org',
    'localhost.example.org',
    'couch.local.example.org',
    '[2001:db8::1]',
    '[fe7f::1]',
    '[fec0::1]',
    '[fbff::1]',
    '[fe00::1]',
    '[::]',
  ];
  for (var i = 0; i < publicAddresses.length; i++) {
    var addr = publicAddresses[i];
    var got = shell.parseAddressCandidates(addr);
    assert.ok(Array.isArray(got), addr + ' should parse');
    assert.strictEqual(got.length, 1, addr + ' must not add http fallback: ' + JSON.stringify(got));
    assert.ok(got[0].indexOf('https://') === 0, addr + ' must use https://: ' + got[0]);
  }
});

test('odd numeric IP shapes never get http fallback', function () {
  var oddShapes = [
    '0x0a000001',
    '0X0A000001',
    '167772161',
    '010.0.0.1',
    '012.0.0.1',
    '0177.0.0.1',
    '10.1',
    '127.1',
    '0x0a000001:8080',
    '167772161:8080',
  ];
  for (var i = 0; i < oddShapes.length; i++) {
    var addr = oddShapes[i];
    var got = shell.parseAddressCandidates(addr);
    assert.ok(Array.isArray(got), addr + ' should parse');
    assert.strictEqual(got.length, 1, addr + ' must not add http fallback: ' + JSON.stringify(got));
    assert.ok(got[0].indexOf('https://') === 0, addr + ' must use https://: ' + got[0]);
  }
});

test('bare home addresses try https first then http', function () {
  var homeAddresses = [
    '10.0.0.1',
    '10.255.255.254:8080',
    '172.16.0.1',
    '172.31.255.254',
    '192.168.1.5:8080',
    '169.254.1.1',
    '127.0.0.1:8080',
    '100.64.0.1',
    '100.127.255.254',
    '[::1]',
    '[::1]:8080',
    '[fc00::1]',
    '[fd12:3456::1]:8080',
    '[fe80::1]',
    '[febf::1]',
    'couch',
    'nas:8080',
    'localhost:8080',
    'couch.local',
    'COUCH.LOCAL',
    'couch.local.',
    'box.lan',
    'tv.home',
    'app.internal',
    'media.home.arpa',
    'MEDIA.HOME.ARPA.',
  ];
  for (var i = 0; i < homeAddresses.length; i++) {
    var addr = homeAddresses[i];
    var got = shell.parseAddressCandidates(addr);
    assert.ok(Array.isArray(got), addr + ' should parse');
    assert.strictEqual(got.length, 2, addr + ' must try https then http: ' + JSON.stringify(got));
    assert.ok(got[0].indexOf('https://') === 0, addr + ' first candidate https://: ' + got[0]);
    assert.ok(got[1].indexOf('http://') === 0, addr + ' second candidate http://: ' + got[1]);
  }
});

test('https:// typed is used as typed, http:// typed without a port tries https:// first', function () {
  assert.deepStrictEqual(Array.prototype.slice.call(shell.parseAddressCandidates('http://couch.example.org')), ['https://couch.example.org', 'http://couch.example.org']);
  assert.deepStrictEqual(Array.prototype.slice.call(shell.parseAddressCandidates('HTTP://nas.local/couch/')), ['https://nas.local/couch', 'http://nas.local/couch']);
  assert.deepStrictEqual(Array.prototype.slice.call(shell.parseAddressCandidates('https://couch.example.org/')), ['https://couch.example.org']);
  assert.deepStrictEqual(Array.prototype.slice.call(shell.parseAddressCandidates('https://couch.local')), ['https://couch.local']);
  assert.deepStrictEqual(Array.prototype.slice.call(shell.parseAddressCandidates('http://192.168.1.5:8080/')), ['http://192.168.1.5:8080']);
  assert.strictEqual(shell.parseAddressCandidates('javascript:alert(1)'), null);
  assert.strictEqual(shell.parseAddressCandidates('file:///etc/passwd'), null);
  assert.strictEqual(shell.parseAddressCandidates('.local'), null);
  assert.strictEqual(shell.parseAddressCandidates('couch..local'), null);
});
