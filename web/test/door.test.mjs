import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';

let seq = 0;
const runDoor = () => import(`../site/js/door.js?case=${seq++}`);

afterEach(() => {
  delete globalThis.CouchAndroid;
  delete globalThis.__couchWord;
});

function captureConsole() {
  const calls = [];
  const saved = {};
  for (const name of ['log', 'info', 'warn', 'error', 'debug']) {
    saved[name] = console[name];
    console[name] = (...args) => calls.push([name, ...args]);
  }
  return {
    calls,
    restore() {
      for (const [name, fn] of Object.entries(saved)) console[name] = fn;
    },
  };
}

test('with a word: calls door.enter(word) as a method, swaps CouchAndroid, deletes __couchWord, stays silent', async () => {
  const real = { load() {}, about: () => '{}' };
  const seen = [];
  const door = {
    enter(word) {
      seen.push({ self: this, word });
      return word === 'open-sesame' ? real : null;
    },
  };
  globalThis.CouchAndroid = door;
  globalThis.__couchWord = 'open-sesame';
  const spy = captureConsole();
  try {
    await runDoor();
  } finally {
    spy.restore();
  }
  assert.equal(seen.length, 1);
  assert.equal(seen[0].self, door, 'enter is called as a method of the door object');
  assert.equal(seen[0].word, 'open-sesame');
  assert.equal(globalThis.CouchAndroid, real);
  assert.equal('__couchWord' in globalThis, false);
  assert.deepEqual(spy.calls, []);
});

test('without a word: calls door.enter(null) as a method and leaves __couchWord absent', async () => {
  const real = { load() {} };
  const seen = [];
  const door = {
    enter(word) {
      seen.push({ self: this, word });
      return real;
    },
  };
  globalThis.CouchAndroid = door;
  delete globalThis.__couchWord;
  await runDoor();
  assert.equal(seen.length, 1);
  assert.equal(seen[0].self, door);
  assert.equal(seen[0].word, null);
  assert.equal(globalThis.CouchAndroid, real);
  assert.equal('__couchWord' in globalThis, false);
});

test('refused: null or non-object leaves CouchAndroid as it is and still deletes __couchWord', async () => {
  for (const answer of [null, undefined, 'nope', 42, false]) {
    const door = { enter() { return answer; } };
    globalThis.CouchAndroid = door;
    globalThis.__couchWord = 'wrong-word';
    await runDoor();
    assert.equal(globalThis.CouchAndroid, door);
    assert.equal('__couchWord' in globalThis, false);
  }
});

test('throwing: leaves CouchAndroid as it is, deletes __couchWord, stays silent', async () => {
  const door = {
    enter() {
      throw new Error('blocked');
    },
  };
  globalThis.CouchAndroid = door;
  globalThis.__couchWord = 'bad-word';
  const spy = captureConsole();
  try {
    await runDoor();
  } finally {
    spy.restore();
  }
  assert.equal(globalThis.CouchAndroid, door);
  assert.equal('__couchWord' in globalThis, false);
  assert.deepEqual(spy.calls, []);
});

test('old app (no enter): leaves CouchAndroid untouched and deletes __couchWord', async () => {
  const oldApp = { load() {}, play() {}, pause() {}, stop() {} };
  globalThis.CouchAndroid = oldApp;
  globalThis.__couchWord = 'unused';
  await runDoor();
  assert.equal(globalThis.CouchAndroid, oldApp);
  assert.equal('__couchWord' in globalThis, false);

  await runDoor();
  assert.equal(globalThis.CouchAndroid, oldApp);
  assert.equal('__couchWord' in globalThis, false);
});

test('browser (no CouchAndroid): does nothing and deletes __couchWord', async () => {
  delete globalThis.CouchAndroid;
  globalThis.__couchWord = 'stray';
  await runDoor();
  assert.equal(globalThis.CouchAndroid, undefined);
  assert.equal('__couchWord' in globalThis, false);

  await runDoor();
  assert.equal(globalThis.CouchAndroid, undefined);
  assert.equal('__couchWord' in globalThis, false);
});

test('door.js is the very first import of main.js and writes nothing to diary or console', () => {
  const mainSrc = readFileSync(new URL('../site/js/main.js', import.meta.url), 'utf8');
  const firstCode = mainSrc
    .split('\n')
    .map((line) => line.trim())
    .find((line) => line && !line.startsWith('//'));
  assert.equal(firstCode, "import './door.js';");

  const doorSrc = readFileSync(new URL('../site/js/door.js', import.meta.url), 'utf8');
  assert.doesNotMatch(doorSrc, /\bimport\b/, 'door.js has no imports that could run before it');
  assert.doesNotMatch(doorSrc, /\b(console|diary)\b/, 'door.js logs nothing to console or diary');
});
