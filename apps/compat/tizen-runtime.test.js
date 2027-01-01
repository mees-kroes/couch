// node --test compat/tizen-runtime.test.js : the keys a Samsung TV hands to the page
import fs from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert';

const code = fs.readFileSync(new URL('./tizen-runtime.js', import.meta.url), 'utf8');

/** Runs the runtime on a pretend TV without a page, and gives back the names it registered. */
function namesOn(tv) {
  const registered = [];
  const device = {
    registerKey(name) {
      if (tv.refuses && tv.refuses.includes(name)) throw new Error('InvalidValuesError');
      registered.push(name);
    },
  };
  if (tv.knows) device.getSupportedKeys = () => tv.knows.map((name, at) => ({ name, code: at }));
  if (tv.batch) {
    device.registerKeyBatch = (names, done, failed) => {
      if (tv.refuses && names.some((name) => tv.refuses.includes(name))) {
        if (tv.batch === 'throws') throw new Error('InvalidValuesError');
        failed(new Error('InvalidValuesError'));
        return;
      }
      registered.push(...names);
      done();
    };
  }
  const box = { CouchShell: {}, tizen: { tvinputdevice: device }, console, setTimeout, clearTimeout };
  box.window = box;
  vm.runInNewContext(code, box);
  return registered;
}

/** What the runtime tells Couch this TV can play. */
function abilitiesOf(version) {
  const box = { tizen: { systeminfo: { getCapability: () => version } }, navigator: { userAgent: '' }, console, setTimeout, clearTimeout };
  box.window = box;
  vm.runInNewContext(code, box);
  return box.CouchAvPlay.detectAbilities();
}

const NUMBERS = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];

test('numbers, channel up and down and the channel list reach the page', () => {
  const names = namesOn({ batch: 'fine' });
  for (const name of [...NUMBERS, 'ChannelUp', 'ChannelDown', 'ChannelList', 'MediaPlayPause']) assert.ok(names.includes(name), name);
  assert.strictEqual(new Set(names).size, names.length);
});

test('a TV only gets the names it knows', () => {
  const names = namesOn({ batch: 'throws', knows: ['MediaPlay', 'ChannelUp', '1', 'VolumeUp'], refuses: ['Caption', 'ChannelList'] });
  assert.deepStrictEqual([...names].sort(), ['1', 'ChannelUp', 'MediaPlay']);
});

for (const batch of ['throws', 'tells later']) {
  test(`one name it refuses costs only that one (${batch})`, () => {
    const names = namesOn({ batch, refuses: ['ChannelList'] });
    assert.ok(!names.includes('ChannelList'));
    for (const name of [...NUMBERS, 'ChannelUp', 'MediaPlay', 'Exit']) assert.ok(names.includes(name), name);
  });
}

test('a TV of before 2016 gets them one by one', () => {
  const names = namesOn({ refuses: ['Caption'] });
  assert.ok(names.includes('7') && names.includes('MediaPause') && !names.includes('Caption'));
});

test('a TV of before 2022 says that it takes 32 tracks in a file, a newer one says nothing', () => {
  for (const version of ['3.0', '4.0', '5.5', '6.0']) assert.strictEqual(abilitiesOf(version).tracks, 32, version);
  for (const version of ['6.5', '7.0', '9.0']) assert.ok(!('tracks' in abilitiesOf(version)), version);
});

test('a TV of 2018 names no DTS, and an older one does', () => {
  assert.ok(!abilitiesOf('4.0').audio.includes('dts') && abilitiesOf('4.0').audio.includes('eac3'));
  assert.ok(abilitiesOf('3.0').audio.includes('dts'));
});
