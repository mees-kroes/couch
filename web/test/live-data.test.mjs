// Live TV as lines of channels (site/js/live-data.js) and the pictures that renew themselves (site/js/live-pic.js):
// against a service that can do `lists`, and against one of before.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { LiveLine, forgetLines, forgetMine, homeList, kindLabel, lastList, lineOf, lineOfChannel, listName, livePicture, localAnswer, noteOn, notePictureGone, rememberList, takeOn } from '../site/js/live-data.js';
import { BigNumber } from '../site/js/live-number.js';
import { LivePics, livePic, showLive } from '../site/js/live-pic.js';
import { source } from '../site/js/source.js';
import { store } from '../site/js/store.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref?.(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref?.(); return t; };

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.hasLiveTv = true;
  svc.state.can = [...svc.state.can, 'lists'];
  forgetLines();
});
afterEach(() => { forgetLines(); forgetMine('maple-nora'); });

async function openApp(profile = 'maple-nora') {
  const token = svc.issueToken('maple');
  const page = install({ url: `${svc.origin}/?view=desktop&profile=${profile}#/home` });
  page.stored.set('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?ld=${run++}`);
  await waitUntil(() => source.can('liveTv') && store.profileId === profile);
  svc.state.lineAsks.length = 0;
  return page;
}
const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(10);
  }
  throw new Error('Timed out waiting for condition');
}
const asks = () => svc.state.lineAsks.map(({ profile, ...rest }) => rest);

test('a line opens with its first part, and the rest comes when somebody gets there, each part once', async () => {
  await openApp();
  const line = lineOf('nl');
  assert.equal(line.total, null, 'nothing is known before the first answer');
  let told = 0;
  line.on(() => { told += 1; });
  const opened = await line.open();
  assert.deepEqual(opened, { ok: true, index: 0 });
  assert.deepEqual(asks(), [{ list: 'NL', kind: 'all', count: '60', from: '0' }]);
  assert.equal(told, 1);
  const { total } = line;
  assert.ok(total > 120, `the Dutch list is long enough for this check: ${total}`);
  assert.equal(line.at(0).name, 'Beacon One');
  assert.equal(line.at(0).number, 1);
  assert.equal(line.at(0).hasPicture, true);
  assert.equal(line.at(60), null, 'not there yet');
  assert.equal(line.lists[0].list, 'mine');
  assert.equal(line.lists[1].list, 'nl');
  assert.equal(line.kinds[0].kind, 'all');
  assert.ok(line.kinds.some((k) => k.kind === 'documentaries'), 'the word the page has always used for documentaries');

  line.need(0, 60);
  assert.equal(svc.state.lineAsks.length, 1, 'what is here is not asked again');
  line.need(50, 70);
  line.need(55, 75);
  await waitUntil(() => line.at(60));
  assert.deepEqual(asks().slice(1), [{ list: 'NL', kind: 'all', count: '60', from: '60' }]);
  assert.equal(line.at(60).number, 61);
});

test('next and previous go round at both ends, and what they lead to is there before the press', async () => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  const last = line.total - 1;
  assert.equal(line.step(0, -1), last);
  assert.equal(line.step(last, 1), 0);
  assert.equal(line.step(3, 2), 5);
  line.around(0);
  await waitUntil(() => line.at(last));
  assert.ok(line.at(1) && line.at(30));
  assert.ok(line.at(last - 29), 'thirty the other way round as well');
  line.around(last);
  await waitMs(50);
  assert.ok(line.at(0) && line.at(29));
});

test('a line opens around a channel, or says that it does not have it', async () => {
  await openApp();
  await lineOf('nl').open({ from: 130 });
  const id = lineOf('nl').at(130).id;
  forgetLines();
  const line = lineOf('nl');
  const opened = await line.open({ at: id });
  assert.deepEqual(opened, { ok: true, index: 130 });
  assert.equal(line.at(130).id, id);
  assert.equal(line.indexOf(id), 130);
  assert.ok(line.at(101) && line.at(159) && !line.at(99), 'half before it, half after it');
  assert.equal((await line.open({ at: 'ch-nobody' })).index, -1);
  assert.equal(line.indexOf('ch-nobody'), -1);
});

test('a number: from the line itself, from the service, for a radio channel, and for nobody', async () => {
  await openApp();
  const line = lineOf('nl', 'sport');
  await line.open();
  svc.state.lineAsks.length = 0;
  const near = await line.byNumber(4);
  assert.equal(near.channel.id, 'ch-dead-first');
  assert.equal(near.line, line, 'the line somebody is in stays when the number is in it');
  assert.equal(svc.state.lineAsks.length, 0);

  const far = await line.byNumber(77);
  assert.equal(far.channel.number, 77);
  assert.equal(far.line, lineOf('nl'), 'a number of another kind leads to the whole list');
  assert.equal(far.line.at(far.index), far.channel);
  assert.deepEqual(asks(), [{ list: 'NL', kind: 'all', count: '60', number: '77' }]);

  assert.equal(await line.byNumber(9999), null);
  svc.state.lineFails = true;
  assert.equal(await line.byNumber(78), null, 'no answer is no channel');
  svc.state.lineFails = false;

  svc.state.lineChannels = [
    { id: 'ch-a', name: 'Beacon One', country: 'NL', kind: 'general', sources: 1 },
    { id: 'ch-r', name: 'Radio Kite', country: 'NL', kind: 'radio', number: 800, sources: 1 },
  ];
  forgetLines();
  const whole = lineOf('nl');
  await whole.open();
  assert.equal(whole.total, 1, 'radio is not in the whole list');
  const radio = await whole.byNumber(800);
  assert.equal(radio.channel.name, 'Radio Kite');
  assert.equal(radio.line.kind, 'radio');
});

test('"mine": first the saved ones, and a number is looked up in the country of the channel that is on', async () => {
  await openApp();
  const mine = lineOf('mine');
  await mine.open();
  assert.equal(mine.list, 'mine');
  assert.equal(mine.at(0).id, 'ch-nl-1');
  assert.deepEqual(mine.kinds, []);
  const found = await mine.byNumber(3, { country: 'gb' });
  assert.equal(found.channel.country, 'gb');
  assert.equal(found.channel.number, 3);
  assert.equal(found.line.list, 'gb');

  forgetMine('maple-nora');
  assert.notEqual(lineOf('mine'), mine, 'after saving a channel this line is made anew');
});

test('what is on moves on, without anything else changing its place', async () => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  const before = line.at(1);
  svc.state.livePlan = (card) => (card.id === before.id ? { ...card, now: { ...card.now, name: 'The Next Show', episode: 'The Long Road' } } : card);
  assert.equal(await line.renew(0, 12), true);
  assert.equal(line.at(1).id, before.id);
  assert.equal(line.at(1).now.name, 'The Next Show');
  assert.equal(line.at(1).now.episode, 'The Long Road');
  svc.state.lineFails = true;
  assert.equal(await line.renew(0, 12), false);
  assert.equal(line.at(1).now.name, 'The Next Show', 'a line that cannot be asked keeps what it had');
});

test('a guide that only repeats the name of the channel says nothing, unless it knows the episode', async () => {
  await openApp();
  const at = (minutes) => Date.now() + minutes * 60000;
  const show = (name, from, until, more = {}) => ({ name, start_at: at(from), end_at: at(until), ...more });
  svc.state.lineChannels = [
    { id: 'ch-p1', name: 'Harbour 1', country: 'NL', kind: 'general', number: 1, sources: 1, now: show(' harbour 1', -10, 20), next: show('Harbour 1', 20, 60) },
    { id: 'ch-p2', name: 'Harbour 2', country: 'NL', kind: 'general', number: 2, sources: 1, now: show('Harbour 2', -10, 20, { episode: 'The Storm' }), next: show('Late Boats', 20, 60) },
    { id: 'ch-p3', name: 'Harbour 3', country: 'NL', kind: 'general', number: 3, sources: 1, now: show('Boat News', -10, 20, { episode: '30.12.2026, 20:00' }), next: show('Harbour 3', 20, 60, { episode: '30/12/2026' }) },
    { id: 'ch-p4', name: 'Harbour 4', country: 'NL', kind: 'general', number: 4, sources: 1, now: show('Top 1000', -10, 20, { episode: '200 - 101' }), next: show('Lighthouse', 20, 60, { episode: '418/427' }) },
  ];
  forgetLines();
  const line = lineOf('nl');
  await line.open();
  assert.equal(line.at(0).now, null);
  assert.equal(line.at(0).next, null);
  assert.equal(line.at(1).now.episode, 'The Storm');
  assert.equal(line.at(1).next.name, 'Late Boats');
  // The day is no name of an episode either.
  assert.equal(line.at(2).now.name, 'Boat News');
  assert.equal(line.at(2).now.episode, null);
  assert.equal(line.at(2).next, null);
  assert.equal(line.at(3).now.episode, '200 - 101');
  assert.equal(line.at(3).next.episode, '418/427');
});

test('a list that changed meanwhile throws away what stood at other places', async () => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  line.need(60, 61);
  await waitUntil(() => line.at(60));
  svc.state.lineChannels = [
    { id: 'ch-new', name: 'Brand New', country: 'NL', kind: 'general', sources: 1 },
    { id: 'ch-old', name: 'Beacon One', country: 'NL', kind: 'general', sources: 1 },
  ];
  await line.renew(0, 12);
  assert.equal(line.total, 2);
  assert.equal(line.at(0).id, 'ch-new');
  assert.equal(line.at(60), null);
});

test('the beginning is kept on the device, and shown while the service is asked', async () => {
  await openApp();
  await lineOf('gb').open();
  forgetLines();
  const again = lineOf('gb');
  assert.equal(again.takeKept(), true);
  assert.equal(again.at(0).country, 'gb');
  assert.equal(lineOf('be').takeKept(), false, 'only of the line that was opened last');
});

test('the list somebody had last comes back, else the one of the own country', async () => {
  await openApp();
  assert.equal(homeList(), 'nl');
  assert.equal(lastList(), 'nl');
  rememberList('gb');
  assert.equal(lastList(), 'gb');
  assert.equal(lastList('maple-tom'), 'nl', 'each person their own');
  rememberList('nonsense');
  assert.equal(lastList(), 'nl');
  assert.equal(listName('mine'), 'Your channels');
  assert.equal(listName('zz'), 'Other');
  assert.equal(kindLabel('nonstop').length > 0, true);
});

test('a channel from elsewhere stands in the line of its country, one of the radio in its own', async () => {
  await openApp();
  assert.equal(lineOfChannel({ country: 'gb', kind: 'sport' }), lineOf('gb'));
  assert.equal(lineOfChannel({ country: 'nl', kind: 'radio' }), lineOf('nl', 'radio'));
  assert.equal(lineOfChannel(null), lineOf('nl'));
});

test('a service of before gives the same lines, made on the device', async () => {
  svc.state.can = svc.state.can.filter((x) => x !== 'lists');
  await openApp();
  assert.equal(source.can('lists'), false);
  const line = lineOf('nl');
  assert.equal((await line.open()).ok, true);
  assert.equal(svc.state.lineAsks.length, 0);
  assert.equal(line.at(0).name, 'Beacon One');
  assert.equal(line.at(0).number, 1);
  assert.equal(line.lists[0].list, 'mine');
  assert.equal(line.lists[1].list, 'nl');
  const british = lineOf('gb', 'sport');
  await british.open();
  assert.ok(british.at(0).kind === 'sport' && british.at(0).country === 'gb');
  const found = await line.byNumber(80);
  assert.equal(found.channel.number, 80);
  line.need(60, 100);
  await waitUntil(() => line.at(99));
  assert.equal(livePicture(line.at(0)), `${IMAGES_PREFIX}programme/prog-1.jpg`, 'the picture of the guide, as before');
});

test('a channel saved a moment ago stays saved while an older answer comes in, and the saved copy on the device keeps its star', async () => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  const c = line.at(2);
  assert.equal(c.isSaved, false);

  let releaseSave;
  const saveGate = new Promise((r) => { releaseSave = r; });
  const origFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    if (String(url).includes(`/api/live/${c.id}/saved`)) await saveGate;
    return origFetch(url, init);
  };
  try {
    source.optimisticSaveChannel('maple-nora', c.id, true);
    const saving = source.saveChannel('maple-nora', c.id, true);
    svc.state.livePlan = (card) => ({ ...card, is_saved: false });
    await line.renew(0, 5);
    assert.equal(line.at(2).id, c.id);
    assert.equal(line.at(2).isSaved, true, 'pending save wins over an older answer saying is_saved: false');
    releaseSave();
    await saving;

    // Next opening from the first part kept on the device (live-line:<profile>) already shows the channel as saved.
    forgetLines();
    const reopened = lineOf('nl');
    assert.equal(reopened.takeKept(), true);
    assert.equal(reopened.at(2).id, c.id);
    assert.equal(reopened.at(2).isSaved, true, 'star is right at the next opening before the service answers');

    // Rolling back a failed unsave restores the kept first part on the device as well.
    source.optimisticSaveChannel('maple-nora', c.id, false);
    assert.equal(source.cachedLiveLine('maple-nora', 'nl', 'all').channels[2].isSaved, false);
    source.rollbackSaveChannel('maple-nora', c.id);
    assert.equal(source.cachedLiveLine('maple-nora', 'nl', 'all').channels[2].isSaved, true);
  } finally {
    globalThis.fetch = origFetch;
    svc.state.livePlan = null;
  }
});

test('a picture: the newest one over the older, the logo when there is none, and nothing while something lies over it', async (t) => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  const c = line.at(0);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  const pic = livePic(c);
  const [first] = pic.querySelectorAll('.live-still');
  assert.equal(first.getAttribute('src'), `${IMAGES_PREFIX}live/ch-nl-1-s.jpg?t=${1_800_000_000_000 / 30000}`);
  showLive(pic, c);
  assert.equal(pic.querySelectorAll('.live-still').length, 1, 'the same picture is not fetched twice');
  first.fire('load');

  const pics = new LivePics();
  pics.keep(pic, c);
  t.mock.timers.tick(30000);
  const two = pic.querySelectorAll('.live-still');
  assert.equal(two.length, 2, 'the older one stays under it until the new one is there');
  two[1].fire('load');
  t.mock.timers.tick(500);
  assert.equal(pic.querySelectorAll('.live-still').length, 1);
  assert.equal(pic.querySelector('.live-still'), two[1]);

  // The one somebody stands on: a newer one every ten seconds.
  pics.stand(pic);
  t.mock.timers.tick(600);
  assert.equal(pic.querySelectorAll('.live-still').length, 2);
  pic.querySelectorAll('.live-still')[1].fire('load');
  t.mock.timers.tick(10000);
  pic.querySelectorAll('.live-still').at(-1).fire('load');
  t.mock.timers.tick(500);
  const held = pic.querySelector('.live-still').getAttribute('src');
  pics.isAsleep = true;
  t.mock.timers.tick(60000);
  assert.equal(pic.querySelector('.live-still').getAttribute('src'), held, 'nothing is fetched under a film');
  pics.isAsleep = false;
  t.mock.timers.tick(10000);
  const newest = pic.querySelectorAll('.live-still').at(-1);
  assert.notEqual(newest.getAttribute('src'), held);

  // One that does not come leaves the picture that was there. It may only have been late: at the next beat it is asked for
  // once more, and after that nobody asks again for a minute.
  newest.fire('error');
  assert.equal(pic.querySelectorAll('.live-still').length, 1);
  assert.equal(livePicture(c), null);
  t.mock.timers.tick(10000);
  assert.equal(pic.querySelectorAll('.live-still').length, 2);
  pic.querySelectorAll('.live-still').at(-1).fire('error');
  t.mock.timers.tick(50000);
  assert.equal(livePicture(c), null);
  assert.equal(pic.querySelectorAll('.live-still').length, 1);
  t.mock.timers.tick(10001);
  assert.ok(livePicture(c));
  pics.stop();

  const none = livePic(line.at(2));
  none.querySelector('.live-still').fire('error');
  assert.ok(none.classList.contains('is-no-pic'));
  assert.ok(none.querySelector('.live-center')?.querySelector('.ch-logo'));
  showLive(none, line.at(1));
  assert.ok(!none.classList.contains('is-no-pic'), 'the next channel in this tile begins with its own picture');
});

test('a tile whose first picture was late gets it within ten seconds, wherever the remote stands', async (t) => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  t.mock.timers.enable({ apis: ['setInterval', 'setTimeout', 'Date'], now: 1_800_000_300_000 });
  const pics = new LivePics();
  const [first, late, never] = [0, 1, 2].map((at) => {
    const pic = livePic(line.at(at));
    pics.keep(pic, line.at(at));
    return pic;
  });
  pics.stand(first);
  first.querySelector('.live-still').fire('load');
  for (const pic of [late, never]) {
    pic.querySelector('.live-still').fire('error');
    assert.ok(pic.classList.contains('is-no-pic'), 'its logo meanwhile');
  }
  t.mock.timers.tick(10000);
  late.querySelector('.live-still').fire('load');
  assert.ok(!late.classList.contains('is-no-pic'));
  assert.equal(late.querySelector('.live-center'), null);
  never.querySelector('.live-still').fire('error');
  t.mock.timers.tick(50000);
  assert.ok(never.classList.contains('is-no-pic'));
  assert.equal(never.querySelector('.live-still'), null, 'one that failed twice is left alone for a minute');
  t.mock.timers.tick(20000);
  assert.ok(never.querySelector('.live-still'), 'and is asked for once more then');
  pics.stop();
});

test('a channel that is opened has the small picture of its tile at once, and the large one comes over it', async (t) => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_800_000_600_000 });
  const large = (c) => livePic(c, { size: 'l' });
  const srcs = (pic) => pic.querySelectorAll('.live-still').map((img) => img.getAttribute('src').replace(/^.*\/live\//, '').replace(/\?.*$/, ''));
  const [seen, notYet] = [line.at(0), line.at(1)];

  livePic(seen).querySelector('.live-still').fire('load');
  livePic(notYet); // its tile was still waiting for a picture
  const pic = large(seen);
  assert.deepEqual(srcs(pic), [`${seen.id}-s.jpg`, `${seen.id}-l.jpg`]);
  const [small, big] = pic.querySelectorAll('.live-still');
  assert.ok(small.classList.contains('is-loaded'), 'seen at once');
  assert.ok(!big.classList.contains('is-loaded'));
  assert.deepEqual(srcs(large(notYet)), [`${notYet.id}-l.jpg`]);
  assert.deepEqual(srcs(livePic(seen)), [`${seen.id}-s.jpg`], 'a tile has one picture');

  big.fire('load');
  t.mock.timers.tick(500);
  assert.deepEqual(srcs(pic), [`${seen.id}-l.jpg`]);

  // The large one does not come: the small one stays. An old one says nothing about now.
  const alone = large(seen);
  alone.querySelectorAll('.live-still')[1].fire('error');
  assert.deepEqual(srcs(alone), [`${seen.id}-s.jpg`]);
  assert.ok(!alone.classList.contains('is-no-pic'));
  t.mock.timers.tick(60001);
  assert.deepEqual(srcs(large(seen)), [`${seen.id}-l.jpg`]);
});

test('a line never holds more questions open than two, and the newest look wins nothing back', async () => {
  await openApp();
  const line = new LiveLine('maple-nora', 'nl');
  await line.open();
  let busy = 0;
  let most = 0;
  svc.state.lineWait = async () => {
    busy += 1;
    most = Math.max(most, busy);
    await waitMs(30);
    busy -= 1;
  };
  line.need(60, line.total);
  await waitUntil(() => line.at(line.total - 1), 5000);
  assert.ok(most <= 2, `${most} at the same time`);
});

test('typed digits show where they lead and go there by themselves; OK at once, Back not at all, nobody says so', async (t) => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const settle = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };
  const gone = [];
  const answers = [];
  const stood = []; // what is on the screen while the channel is being put on
  const number = new BigNumber({
    find: (n) => new Promise((r) => { answers.push((ok = true) => r(ok ? { line, index: n - 1, channel: line.at(n - 1) } : null)); }),
    go: (found) => { gone.push(found.channel.number); stood.push(text()); },
  });
  const text = () => [number.el.hidden, number.big.textContent, number.name.textContent];

  assert.equal(number.type('a'), false);
  assert.equal(number.type('0'), true, 'a nought in front leads nowhere');
  assert.deepEqual(text(), [true, '', '']);
  number.type('1');
  assert.deepEqual(text(), [false, '1', '']);
  number.type('2');
  answers[0]();
  await settle();
  assert.deepEqual(text(), [false, '12', ''], 'the answer for 1 comes too late to count');
  answers[1]();
  await settle();
  assert.deepEqual(text(), [false, '12', line.at(11).name]);
  t.mock.timers.tick(1499);
  assert.deepEqual(gone, []);
  t.mock.timers.tick(1);
  assert.deepEqual(gone, [12]);
  assert.deepEqual(stood, [[false, '12', line.at(11).name]], 'it stays until the player shows the same number');
  assert.equal(number.el.hidden, true);

  // OK before the answer is there: it goes the moment it is.
  number.type('7');
  assert.equal(number.enter(), true);
  assert.deepEqual(gone, [12]);
  answers[2]();
  await settle();
  assert.deepEqual(gone, [12, 7]);

  number.type('9');
  assert.equal(number.cancel(), true);
  answers[3]();
  await settle();
  t.mock.timers.tick(5000);
  assert.deepEqual(gone, [12, 7], 'Back takes it away');
  assert.equal(number.enter(), false);
  assert.equal(number.cancel(), false);

  number.type('9');
  number.type('9');
  answers[5](false);
  await settle();
  assert.deepEqual(text(), [false, '99', 'No channel 99']);
  t.mock.timers.tick(1500);
  assert.equal(number.el.hidden, false, 'long enough to read it');
  t.mock.timers.tick(1500);
  assert.equal(number.el.hidden, true);
  assert.deepEqual(gone, [12, 7]);

  // The channel that is being put on stands there too, but typing goes over it.
  number.show(line.at(3));
  assert.deepEqual(text(), [false, '4', '']);
  number.type('5');
  assert.equal(number.big.textContent, '5');
  number.cancel();
  assert.equal(number.big.textContent, '4');
  number.show({ name: 'Harbour - Beacon', number: null });
  assert.deepEqual([number.big.hidden, number.name.textContent], [true, 'Harbour - Beacon']);
  number.hide();
  assert.equal(number.el.hidden, true);
});

test('while "No channel" stands on screen, a new digit starts a new number at once and OK or Back takes the message away', async (t) => {
  await openApp();
  const line = lineOf('nl');
  await line.open();
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    const settle = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };
    const gone = [];
    const number = new BigNumber({
      find: async (n) => (n === 1 ? { line, index: 0, channel: line.at(0) } : null),
      go: (found) => gone.push(found.channel.number),
    });

    // While "No channel 9" stands there after OK, typing '1' clears the message and starts '1' at once.
    number.type('9');
    await settle();
    number.enter();
    assert.equal(number.el.hidden, false);
    t.mock.timers.tick(500);
    assert.equal(number.type('1'), true);
    assert.equal(number.digits, '1');
    assert.equal(number.el.classList.contains('is-none'), false);
    await settle();
    assert.equal(number.name.textContent, line.at(0).name);
    number.enter();
    assert.deepEqual(gone, [1]);

    // While "No channel 9" stands there, pressing OK takes the message away at once instead of keeping it up longer.
    number.type('9');
    await settle();
    number.enter();
    t.mock.timers.tick(500);
    assert.equal(number.el.hidden, false);
    assert.equal(number.enter(), true);
    assert.equal(number.el.hidden, true);
    assert.equal(number.isTyping, false);

    // After the 1.5 s wait turns into "No channel 9", Back takes the message away at once too.
    number.type('9');
    await settle();
    t.mock.timers.tick(1500);
    assert.equal(number.el.hidden, false);
    assert.equal(number.cancel(), true);
    assert.equal(number.el.hidden, true);
  } finally {
    t.mock.timers.reset();
  }
});

test('scrolling fast into a long list asks for what is on screen first and drops older skipped parts beyond three', async () => {
  await openApp();
  svc.state.lineChannels = Array.from({ length: 1200 }, (_, i) => ({
    id: `ch-q-${i + 1}`, number: i + 1, name: `Queue ${i + 1}`, country: 'NL', kind: 'general', sources: 1,
  }));
  const order = [];
  const gates = [];
  let inFlight = 0;
  let maxInFlight = 0;
  svc.state.lineWait = async (q) => {
    if (q.from !== '0') {
      order.push(Number(q.from));
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((r) => gates.push(r));
      inFlight -= 1;
    }
  };
  try {
    const big = lineOf('nl', 'all', 'maple-nora');
    await big.open();
    for (let from = 60; from <= 600; from += 60) big.need(from, from + 1);
    await waitUntil(() => gates.length >= 2);
    // Drain every queued part.
    while (gates.length || big.busy > 0) {
      while (gates.length) gates.shift()();
      await waitMs(15);
    }
    assert.ok(maxInFlight <= 2, `at most two questions at once (saw ${maxInFlight})`);
    assert.deepEqual(order.slice(0, 3), [60, 120, 600], 'the newest look (600) jumps ahead of skipped parts');
    assert.deepEqual(order, [60, 120, 600, 540, 480, 420], 'only the newest look and the last three older waiting parts go out');
    assert.equal(big.at(180), null, 'skipped older middle part was dropped');

    // Walking back to a dropped part still asks for it cleanly.
    svc.state.lineWait = null;
    big.need(180, 181);
    await waitUntil(() => big.at(180));
    assert.equal(big.at(180).id, 'ch-q-181');
  } finally {
    svc.state.lineWait = null;
    svc.state.lineChannels = null;
  }
});

test('a late older answer cannot wipe newer channels, while an older part of the same list still fills its places', async () => {
  const make = (n, tag = 'nl') => Array.from({ length: n }, (_, i) => ({
    id: `ch-${tag}-${i + 1}`, number: i + 1, name: `${tag} ${i + 1}`, country: 'nl', kind: 'general', sources: 1,
  }));
  const line = new LiveLine('maple-nora', 'nl');
  const lists = [{ list: 'nl', channels: 200 }];
  const kinds = [{ kind: 'all', channels: 200 }];

  assert.equal(line.take({ readAt: 2000, list: 'nl', kind: 'all', lists, kinds, total: 199, from: 120, channels: make(60, 'new') }), true);
  // Older answer with a different total is dropped so newer data stays intact.
  assert.equal(line.take({ readAt: 1000, list: 'nl', kind: 'all', lists, kinds, total: 200, from: 60, channels: make(60, 'old') }), false);
  assert.equal(line.total, 199);
  assert.equal(line.at(120).id, 'ch-new-1');
  assert.equal(line.at(60), null);

  // Older answer for the same list (same total, no conflicting places) still fills missing places.
  assert.equal(line.take({ readAt: 1500, list: 'nl', kind: 'all', lists, kinds, total: 199, from: 60, channels: make(60, 'part1') }), true);
  assert.equal(line.at(60).id, 'ch-part1-1');
  assert.equal(line.at(120).id, 'ch-new-1');
  assert.equal(line.readAt, 2000, 'readAt does not move backwards');

  // Equal or missing readAt is accepted even when the list changed.
  assert.equal(line.take({ readAt: 2000, list: 'nl', kind: 'all', lists, kinds, total: 198, from: 0, channels: make(60, 'eq') }), true);
  assert.equal(line.total, 198);
  assert.equal(line.at(0).id, 'ch-eq-1');
  assert.equal(line.take({ readAt: null, list: 'nl', kind: 'all', lists, kinds, total: 197, from: 0, channels: make(60, 'missing') }), true);
  assert.equal(line.total, 197);
  assert.equal(line.at(0).id, 'ch-missing-1');
});

test('an empty "Your channels" moves under the real list name and is not kept as "mine"', async () => {
  const token = svc.issueToken('solo');
  const page = install({ url: `${svc.origin}/?view=desktop&profile=solo-bram#/home` });
  page.stored.set('couch-device', JSON.stringify({ token, household: 'solo', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?ld=${run++}`);
  await waitUntil(() => source.can('lists') && store.profileId === 'solo-bram');

  rememberList('mine', 'solo-bram');
  const line = lineOf('mine', 'all', 'solo-bram');
  const res = await line.open();
  assert.equal(res.ok, true);
  assert.equal(line.list, 'nl', 'service fell back to NL');
  assert.equal(lineOf('nl', 'all', 'solo-bram') === line, true, 'cached under the real list name (nl)');
  assert.equal(lineOf('mine', 'all', 'solo-bram').list, 'mine', 'empty "mine" was not kept under its old key');
  assert.equal(lineOf('mine', 'all', 'solo-bram').total, null, 'fresh "mine" line starts empty');
  assert.notEqual(localStorage.getItem('couch-live-list:solo-bram'), 'mine', 'empty "mine" is not kept in storage');
});

test('slow live pictures never stack more than two and a late unwanted picture removes itself', async (t) => {
  await openApp();
  const c = { id: 'ch-slow', name: 'Slow', fromService: true, hasPicture: true, logo: null };
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_800_000_000_000 });
  try {
    const pic = document.createElement('span');
    pic.className = 'live-pic';
    pic.live = { id: null, url: null, size: 's' };
    // Three slow ticks before anything loads: never more than two images in the tile.
    showLive(pic, c, 10000);
    const img0 = pic.querySelector('.live-still');
    t.mock.timers.tick(10000);
    showLive(pic, c, 10000);
    const img1 = pic.querySelectorAll('.live-still').at(-1);
    t.mock.timers.tick(10000);
    showLive(pic, c, 10000);
    assert.ok(pic.querySelectorAll('.live-still').length <= 2, 'at most two images while waiting');
    img0.fire('load');
    img1.fire('load');
    assert.equal(pic.querySelectorAll('.live-still').length, 1, 'late unloaded images do not pile up');

    // A loaded picture stays underneath while two newer ticks arrive, keeping at most two on top of each other.
    const shown = pic.querySelector('.live-still');
    shown.fire('load');
    t.mock.timers.tick(10000);
    showLive(pic, c, 10000);
    const slowNext = pic.querySelectorAll('.live-still').at(-1);
    assert.equal(pic.querySelectorAll('.live-still').length, 2);
    t.mock.timers.tick(10000);
    showLive(pic, c, 10000);
    assert.equal(pic.querySelectorAll('.live-still').length, 2, 'loaded backdrop + newest only, superseded slow still dropped');
    assert.ok(pic.contains(shown), 'already-loaded picture stays visible underneath');
    // A late load on a superseded picture removes itself instead of lingering.
    pic.append(slowNext);
    slowNext.fire('load');
    assert.equal(pic.contains(slowNext), false, 'late picture that is no longer wanted removes itself');
  } finally {
    t.mock.timers.reset();
  }
});

test('localAnswer does not write numbers into caller channels, legacy livePicture pauses after a 404, and forgetLines clears all state', async (t) => {
  const input = [
    { id: 'c1', name: 'One', country: 'nl', kind: 'general', sources: 1 },
    { id: 'c2', name: 'Two', country: 'nl', kind: 'general', sources: 1 },
  ];
  const ans = localAnswer({ channels: input, saved: ['c1'], watched: [], home: 'nl' }, { list: 'nl', kind: 'all', count: 60 });
  assert.equal(ans.channels[0].number, 1);
  assert.equal(ans.channels[1].number, 2);
  assert.equal(input[0].number, undefined, 'caller channel objects are not mutated');
  assert.equal(input[1].number, undefined);

  // Without `lists`, a channel whose guide picture failed pauses too before asking again.
  svc.state.can = svc.state.can.filter((x) => x !== 'lists');
  await openApp();
  const line = lineOf('nl');
  await line.open();
  const ch = line.at(0);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    assert.ok(livePicture(ch), 'has guide picture before error');
    notePictureGone(ch);
    assert.equal(livePicture(ch), null, 'pauses after a missing picture even without lists');
    t.mock.timers.tick(5001);
    assert.ok(livePicture(ch), 'it may only have been late');
    notePictureGone(ch);
    t.mock.timers.tick(59000);
    assert.equal(livePicture(ch), null);
    t.mock.timers.tick(1001);
    assert.ok(livePicture(ch), 'tries again after a minute');

    // forgetLines() clears lines, local cache, picture pause, and noted channel; clearStorage clears remembered lists.
    notePictureGone(ch);
    noteOn(line, 0, ch);
    rememberList('be', 'maple-nora');
    forgetLines();
    assert.ok(livePicture(ch), 'forgetLines clears without pause');
    assert.equal(takeOn(), null, 'forgetLines clears noted channel');
    assert.equal(lastList('maple-nora'), 'be', 'plain forgetLines keeps remembered list');
    forgetLines({ clearStorage: true });
    assert.equal(localStorage.getItem('couch-live-list:maple-nora'), null, 'clearStorage drops couch-live-list:*');
  } finally {
    t.mock.timers.reset();
  }
});
