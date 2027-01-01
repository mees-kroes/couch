// The player and its menus, the parts of an episode, the lists of languages, and the faces that move.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { videoFiles } from '../site/data/files.js';
import { enableDemo } from '../site/js/demo.js';
import { audioNow, inQuality, qualityRows, spokenIn, subtitlesIn, videoNow, wordsNow } from '../site/js/files.js';
import { registerLanguage } from '../site/js/language.js';
import { Parts } from '../site/js/parts.js';
import { readOptions } from '../site/js/options.js';
import { store } from '../site/js/store.js';

enableDemo();
registerLanguage('nl', JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8')));

let run = 0;
const people = ['alex', 'sam', 'robin'];
const kept = new Map(people.map((id) => [id, { progress: [...store.person(id).progress], watched: [...store.person(id).watched].map(([k, v]) => [k, [...v]]) }]));
function fresh() {
  for (const id of people) {
    store.person(id).progress = new Map(kept.get(id).progress);
    store.person(id).watched = new Map(kept.get(id).watched.map(([k, v]) => [k, new Set(v)]));
  }
  for (const list of ['playing', 'refused', 'broken']) store[list].clear();
  Object.assign(store, { quality: null, settings: null, unattended: 0, wishes: 0, player: { volume: 1, muted: false } });
}
afterEach(fresh);
const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const BASE = 'http://127.0.0.1/?demo=1&trailers=on&chrome=0';
// settings: what storage holds for Alex.
async function start(rest, { settings } = {}) {
  const page = install({ url: `${BASE}${/find=/.test(rest) ? '' : '&find=0'}&${rest}` });
  if (settings) page.stored.set('couch-preview-settings', typeof settings === 'string' ? settings : JSON.stringify({ alex: settings }));
  await import(`../site/js/main.js?player=${run++}`);
  return page;
}
// With a clock that the test moves.
const timed = (rest, body, options) => async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  await body(await start(rest, options), (ms) => t.mock.timers.tick(ms));
};
const one = (page, selector) => page.screen.querySelector(selector);
const all = (page, selector) => page.screen.querySelectorAll(selector);
const focused = (page) => one(page, '.is-focus');
const press = (page, text, inside = '.panel') => one(page, inside).querySelectorAll('button').find((b) => b.textContent.startsWith(text)).click();
const lines = (page) => all(page, '.choice').map((b) => b.textContent);
const chosen = (page) => all(page, '.choice').filter((b) => b.getAttribute('aria-pressed') === 'true').map((b) => b.querySelector('.choice-words').textContent);
const time = (page) => one(page, '.player-time').textContent;
const said = (page) => one(page, '.player-say').textContent;
const note = (page) => one(page, '.panel-note')?.textContent;
const names = (page, side) => one(page, `.player-${side}`).querySelectorAll('button').map((b) => b.getAttribute('aria-label') ?? b.textContent);

test('the player has only the buttons that are asked for, in every view', async () => {
  const right = ['Audio and subtitles', 'Quality'];
  for (const [view, more] of [['tv', []], ['desktop', ['Mute (M)', 'Full screen (F)']], ['phone', []]]) {
    const series = await start(`view=${view}&profile=alex#/play/orbital-horizon/2/3`);
    assert.deepEqual(names(series, 'left'), view === 'phone' ? ['Previous episode', 'Next episode'] : ['Previous episode', 'Pause', 'Next episode'], view);
    assert.deepEqual(names(series, 'right'), [...right, ...more], view);
    assert.equal(all(series, '.player-volume').length, view === 'desktop' ? 1 : 0);
    const movie = await start(`view=${view}&profile=alex#/play/sintel`);
    assert.deepEqual(names(movie, 'left'), view === 'phone' ? [] : ['Pause'], view);
    assert.deepEqual(names(movie, 'right'), [...right, ...more], view);
  }
  const first = await start('view=desktop&profile=alex#/play/orbital-horizon/1/1');
  assert.ok(one(first, '.player-previous').hasAttribute('disabled') && !one(first, '.player-following').hasAttribute('disabled'));
});

test('the remote: OK pauses, left and right skip, down reaches the buttons, Back closes the menu and then leaves', async () => {
  const page = await start('view=tv&profile=robin#/play/sintel');
  const toggle = () => one(page, '.player-toggle').getAttribute('aria-label');
  page.press('Enter');
  assert.equal(toggle(), 'Play');
  page.press('Enter', 'ArrowRight', 'ArrowRight', 'ArrowLeft');
  assert.equal(toggle(), 'Pause');
  assert.equal(time(page), '0:10');
  page.press('ArrowUp');
  assert.equal(focused(page), null, 'nothing above the time line');
  page.press('ArrowDown', 'ArrowRight', 'ArrowRight');
  assert.equal(focused(page).textContent, 'Quality');
  assert.equal(time(page), '0:10');
  page.press('Enter', 'ArrowDown', 'ArrowDown', 'ArrowDown');
  assert.equal(focused(page).textContent, 'Try another one');
  page.press('Escape');
  assert.equal(one(page, '.panel'), null);
  assert.equal(focused(page).textContent, 'Quality', 'back on the button it came from');
  page.press('ArrowUp', 'Enter');
  assert.equal(toggle(), 'Play');
  page.press('Escape');
  assert.equal(one(page, '.player'), null);
});

test('the quality menu: at most four rows, no scrolling on TV/desktop, and nothing technical', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start(`view=${view}&profile=alex&menu=quality#/play/charge`);
    assert.equal(one(page, '.panel-top'), null);
    const rows = all(page, '.quality');
    assert.deepEqual(rows.map((r) => r.querySelector('.choice-name').textContent), ['4K', 'Full HD', 'HD', 'SD']);
    assert.equal(chosen(page).length, 1);
    assert.deepEqual([rows[0], rows[3]].map((r) => r.querySelector('.choice-note')?.textContent ?? ''), ['', 'Takes a moment']);
    assert.equal(one(page, '.panel-fix-ask').textContent, 'Not right?');
    assert.equal(one(page, '.panel-try').textContent, 'Try another one');
    assert.doesNotMatch(one(page, '.panel').textContent, /\b(\d+(\.\d+)? ?(GB|MB|Mbps)|HEVC|x26[45]|AV1|mkv|mp4|seed|1080p|2160p|Your Media|HDR|Instant|Direct|p2p)\b/i);
  }
  const dutch = await start('view=tv&profile=alex&menu=quality&lang=nl#/play/orbital-horizon/2/3');
  assert.match(one(dutch, '.panel').textContent, /^Kwaliteit.*Even wachten/);
  assert.equal(names(dutch, 'right')[0], 'Audio en ondertiteling');
  assert.equal(all(await start('view=tv&profile=alex&menu=quality#/play/sintel'), '.quality').length, 3, 'no 4K of this one');
  for (const name of ['base', 'tv', 'desktop', 'player']) {
    const css = readFileSync(new URL(`../site/css/${name}.css`, import.meta.url), 'utf8');
    for (const [rule] of css.matchAll(/^[^\n{]*(?:panel|choice)[^\n{]*\{[^}]*\}/gm)) {
      if (name === 'player' && /^\.phone\b/.test(rule.trim())) continue; // phone menus scroll inside when taller than the screen
      assert.doesNotMatch(rule, /overflow(-y)?: *(auto|scroll)|hidden auto/, name);
    }
  }
});

test('the best file of a quality starts at once, then has their languages, then looks better', () => {
  store.settings = { robin: { language: 'nl' } };
  store.profileId = 'robin';
  const route = { id: 'sintel' };
  for (const { quality } of qualityRows(route, videoNow(route))) {
    const worth = inQuality(route, quality).map((f) => [f.instant, f.languages.includes('nl'), spokenIn(f).includes('en'), f.picture].map(Number));
    for (let i = 1; i < worth.length; i++) {
      const k = worth[i].findIndex((n, j) => n !== worth[i - 1][j]);
      assert.ok(k < 0 || worth[i][k] < worth[i - 1][k], `${quality} ${i}`);
    }
  }
});

test('another quality takes over at the same second', timed('view=tv&profile=robin&find=5&menu=quality#/play/sintel', async (page, wait) => {
  const rowNote = (q) => all(page, '.quality').find((r) => r.querySelector('.choice-name').textContent === q)?.querySelector('.choice-note')?.textContent;
  assert.match(chosen(page)[0], /^Full HD/);
  page.press('ArrowDown', 'Enter');
  assert.deepEqual([rowNote('HD'), said(page)], ['Changing', 'Changing']);
  assert.match(chosen(page)[0], /^Full HD/, 'the old one goes on until then');
  wait(1500);
  assert.match(chosen(page)[0], /^HD/);
  assert.equal(rowNote('HD'), undefined);
  assert.equal(said(page), '');
  assert.equal(time(page), '0:01', 'it never stopped');
  page.press('ArrowDown', 'Enter');
  wait(1500);
  assert.match(chosen(page)[0], /^HD/, 'one that is not instant takes a search');
  wait(3500);
  assert.match(chosen(page)[0], /^SD/);
  assert.match(focused(page).textContent, /^SD/, 'the focus stayed');
}));

test('a file that does not start changes nothing, and says so on the row', timed('view=phone&profile=alex&menu=quality#/play/orbital-horizon/2/3', async (page, wait) => {
  const before = chosen(page);
  press(page, 'HD');
  wait(1500);
  const hd = all(page, '.quality').find((r) => r.querySelector('.choice-name').textContent === 'HD');
  assert.equal(hd.querySelector('.choice-note').textContent, 'Doesn’t work');
  assert.deepEqual(chosen(page), before);
  press(page, 'HD');
  wait(1500);
  assert.match(chosen(page)[0], /^HD/, 'the next best one of that quality');
}));

test('Not right: the next one of the same quality, the one before, then every other one that is ready, and an honest end', timed('view=tv&profile=robin&menu=quality#/play/sintel', async (page, wait) => {
  const { id } = videoNow({ id: 'sintel' });
  const tryBtn = () => one(page, '.panel-try');
  const backBtn = () => one(page, '.panel-before');
  const fullHdNote = () => all(page, '.quality')[0].querySelector('.choice-note')?.textContent;
  assert.equal(tryBtn().textContent, 'Try another one');
  assert.ok(!backBtn(), 'nothing before the first');
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown');
  assert.equal(focused(page), tryBtn());
  page.press('Enter', 'Enter');
  assert.equal(fullHdNote(), 'Changing');
  wait(1500);
  assert.equal(videoNow({ id: 'sintel' }).id, inQuality({ id: 'sintel' }, 'Full HD')[1].id, 'an impatient second press skips nothing');
  assert.ok(store.refused.has(id));
  assert.ok(focused(page) === tryBtn(), 'and the remote is still on the same button');
  page.press('ArrowLeft');
  assert.equal(focused(page).textContent, 'Previous');
  page.press('Enter');
  wait(1500);
  assert.equal(videoNow({ id: 'sintel' }).id, id);
  assert.ok(!store.refused.has(id), 'it is good again');
  assert.ok(!backBtn() && focused(page) === tryBtn());
  const now = () => videoNow({ id: 'sintel' });
  const ready = ['Full HD', '4K', 'HD', 'SD'].flatMap((q) => inQuality({ id: 'sintel' }, q)).filter((f) => f.instant && !f.fails).map((f) => f.id);
  const had = [now().id];
  for (let i = 0; i < 80 && !tryBtn().hasAttribute('disabled'); i++) { tryBtn().click(); wait(1500); if (had.at(-1) !== now().id) had.push(now().id); }
  assert.deepEqual(had.slice(0, ready.length), ready, 'ready ones first, of this quality and then of the others; a download comes last');
  assert.equal(tryBtn().textContent, 'No other one');
  assert.equal(focused(page).textContent, 'Previous');
  const again = await start('view=tv&profile=robin&menu=quality#/play/sintel');
  assert.equal(one(again, '.panel-try').textContent, 'No other one', 'it is remembered for this title');
}));

test('audio and subtitles stand beside each other, one line per language', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start(`view=${view}&profile=alex&menu=languages#/play/coffee-run`, { settings: { language: 'nl' } });
    const [audio, words] = all(page, '.panel-column').map((c) => c.querySelectorAll('.choice').map((b) => b.querySelector('.choice-name').textContent));
    assert.deepEqual(words, ['Uit', 'Nederlands', 'Engels', 'Meer talen'], view);
    assert.deepEqual(all(page, '.panel-fix').map((n) => n.textContent), ['Klopt het niet?Probeer een andere'], view);
    assert.equal(new Set(audio).size, audio.length);
    assert.deepEqual(chosen(page), ['Koreaans', 'Nederlands']);
    press(page, 'Meer talen');
    const more = lines(page);
    assert.equal(new Set(more).size, more.length);
    assert.ok(more.length > 6 && !more.includes('Nederlands') && !more.includes('Engels'));
    assert.ok(all(page, '.panel-line').length <= 6, 'two beside each other');
  }
});

test('the remote moves between the two columns', async () => {
  const page = await start('view=tv&profile=alex&menu=languages#/play/coffee-run');
  assert.equal(focused(page).textContent, 'English', 'it starts at the subtitles');
  page.press('ArrowLeft');
  assert.equal(focused(page).closest('.panel-column').getAttribute('aria-label'), 'Audio');
  page.press('ArrowRight', 'ArrowUp', 'ArrowUp');
  assert.equal(focused(page).textContent, 'Off');
  page.press('Enter');
  assert.deepEqual(chosen(page), ['Korean', 'Off']);
  assert.ok(!one(page, '.panel-fix') && !one(page, '.panel-steps'), 'there is nothing to be right');
  assert.equal(one(page, '.player-words').hidden, true);
});

test('commentary and described audio are never picked and never listed', () => {
  store.profileId = 'robin';
  for (const [id, language] of [['sintel', 'en'], ['coffee-run', 'ko'], ['spring', 'en']]) for (const file of videoFiles({ id })) assert.equal(audioNow({ id }, file), language);
  assert.ok(videoFiles({ id: 'sintel' }).some((f) => f.audio[0].kind === 'commentary'));
  assert.deepEqual(spokenIn({ audio: [{ language: 'fr', kind: 'commentary' }, { language: 'en', kind: 'main' }] }), ['en']);
});

test('what somebody picks during a show stays for that show, and for nothing else', async () => {
  const first = await start('view=tv&profile=alex&menu=languages#/play/orbital-horizon/2/3');
  press(first, 'More languages');
  press(first, 'French');
  const settings = first.stored.get('couch-preview-settings');
  const words = async (route) => one(await start(`view=tv&profile=alex#/play/${route}`, { settings }), '.player-words').getAttribute('lang');
  assert.equal(await words('orbital-horizon/2/4'), 'fr');
  assert.equal(await words('farther-light/1/1'), 'en');
  assert.equal(store.me.options.subtitles, null, 'their own list did not change');
});

test('the first language of the list that the video has is used', () => {
  store.profileId = 'robin';
  const route = { id: 'charge' };
  const [video] = videoFiles(route);
  const words = (options) => { store.settings = { robin: options }; return wordsNow(route, video); };
  assert.equal(words({ language: 'nl' }), 'en', 'there is no Dutch, so the next one');
  assert.equal(words({ language: 'nl', subtitles: ['nl'] }), null);
  assert.equal(words({ subtitles: ['nl', 'fr', 'en'] }), 'fr');
  assert.equal(words({ subtitles: ['fr'], subtitlesOn: false }), null);
  store.settings = { robin: { audio: ['nl', 'de', 'original'] } };
  assert.equal(audioNow({ id: 'spring' }, videoFiles({ id: 'spring' })[0]), 'nl');
  assert.equal(audioNow(route, { audio: [{ language: 'en', kind: 'main' }, { language: 'de', kind: 'main' }] }), 'de');
});

test('a language that is not there and one that may be off are said quietly', async () => {
  const dutch = { settings: { language: 'nl' } };
  const none = await start('view=tv&profile=alex&menu=languages#/play/charge', dutch);
  const line = all(none, '.choice').find((b) => b.textContent.startsWith('Nederlands'));
  assert.ok(line.hasAttribute('disabled') && /Niet beschikbaar/.test(line.textContent));
  const unsure = await start('view=tv&profile=alex&menu=languages#/play/fathom-line/3/2', dutch);
  assert.equal(chosen(unsure)[0], 'NederlandsLoopt misschien niet gelijk');
  const sure = await start('view=tv&profile=alex&menu=languages#/play/orbital-horizon/2/3', dutch);
  assert.equal(chosen(sure)[0], 'Nederlands', 'nothing is said when it is certain');
});

test('subtitles that are not right: another one at once, the way back, and the size, all on the one page', async () => {
  const page = await start('view=tv&profile=alex&menu=languages#/play/farther-light/2/5');
  const reading = () => all(page, '.choice').filter((b) => b.getAttribute('aria-pressed') === 'true').pop();
  const count = () => reading().querySelector('.choice-note')?.textContent ?? '';
  assert.equal(count(), '', 'the first one says nothing');
  assert.ok(!one(page, '.panel-before') && one(page, '.panel-fix-ask'), 'nothing to go back to yet');
  while (!focused(page).classList.contains('panel-try')) page.press('ArrowDown');
  page.press('Enter');
  const [, most] = count().split(' of ');
  assert.ok(Number(most) >= 2);
  assert.equal(count(), `2 of ${most}`);
  assert.ok(!one(page, '.panel-fix-ask') && one(page, '.panel-before'), 'the way back stands where the question was');
  // The remote stays on the same button, although there is one more beside it now. At the end only the way back is left.
  for (let n = 3; n <= Number(most); n++) {
    assert.ok(focused(page).classList.contains('panel-try'), `still there before number ${n}`);
    page.press('Enter');
    assert.equal(count(), `${n} of ${most}`);
  }
  assert.equal(one(page, '.panel-try').textContent, 'No other one');
  assert.ok(focused(page).classList.contains('panel-before'));
  for (let n = Number(most) - 1; n >= 1; n--) {
    one(page, '.panel-before').click();
    assert.equal(count(), n > 1 ? `${n} of ${most}` : '');
  }
  assert.ok(one(page, '.panel-fix-ask') && !one(page, '.panel-before'), 'as it began');
  assert.ok(focused(page).classList.contains('panel-try'));
  for (const [name, size] of [['Large', 'large'], ['Small', 'small']]) {
    one(page, '.panel-steps').querySelectorAll('button').find((b) => b.getAttribute('aria-label') === name).click();
    assert.ok(one(page, '.player-words').classList.contains(`is-${size}`));
  }
  assert.equal(JSON.parse(page.stored.get('couch-preview-settings')).alex.subtitleSize, 'small');
  const route = { id: 'orbital-horizon', s: 2, e: 3 };
  assert.deepEqual(subtitlesIn(route, videoFiles(route).find((f) => f.languages.includes('nl')), 'nl').map((f) => [f.how, f.sure]), [['inside', true], ['exact', true], ['lined', true], ['lined', false]]);
});

// Parts of an episode ------------------------------------------------------------------

test('what is skipped by itself, what gets a button, and what stays', () => {
  const TOTAL = 3000;
  const route = { id: 'orbital-horizon', s: 2, e: 3 };
  const [first, later] = [new Parts(route, TOTAL), new Parts(route, TOTAL, { begun: true })];
  const part = (parts, kind) => parts.list.find((p) => p.kind === kind);
  const [intro, ad] = [part(later, 'intro'), part(later, 'ad')];
  assert.deepEqual(later.list.map((p) => p.kind), ['recap', 'intro', 'ad', 'credits', 'preview']);
  assert.equal(first.toSkip(intro.start), null);
  assert.equal(first.toOffer(intro.start).kind, 'intro');
  assert.equal(first.toOffer(intro.end), null, 'the button goes when the intro ends');
  assert.equal(first.toSkip(ad.start).kind, 'ad', 'ads always');
  for (const kind of ['recap', 'preview']) assert.deepEqual([first.toSkip(part(first, kind).start), first.toOffer(part(first, kind).start).kind], [null, kind]);
  assert.equal(first.toOffer(part(first, 'credits').start), null, 'the card takes care of these');
  assert.equal(later.toOffer(intro.start), null);
  assert.equal(later.toSkip(intro.start), intro);
  later.landed(intro.end + 5, intro.end - 5);
  assert.equal(later.toSkip(intro.end - 5), null, 'back into it by hand: nobody is thrown out');
  assert.equal(later.toOffer(intro.end - 5), intro, 'and there is a button to leave');
  later.landed(ad.start - 5, ad.start + 5);
  assert.equal(later.toSkip(ad.start + 5), ad, 'forward into an ad is no wish to see it');
  later.landed(ad.start - 5, ad.start + 5);
  assert.equal(later.toSkip(ad.start + 5), null, 'but into one that was skipped it is');
  const { pieces } = later;
  assert.deepEqual([pieces[0].start, pieces[pieces.length - 1].end], [0, TOTAL]);
  for (let i = 1; i < pieces.length; i++) assert.equal(pieces[i].start, pieces[i - 1].end);
  assert.equal(new Parts({ id: 'sintel' }, TOTAL).pieces.length, 1, 'no data, nothing to see');
});

test('times from somebody else\'s copy never cost a piece of the story', () => {
  const route = { id: 'series-1411', s: 3, e: 19 };
  const list = [{ kind: 'intro', start: 4, end: 39 }, { kind: 'credits', start: 2590, end: 2619 }];
  const made = (total, more) => new Parts(route, total, { begun: true, parts: list, ...more });
  const [same, longer, shorter] = [made(2619), made(2625), made(2612)];
  assert.deepEqual([same.over, longer.over, shorter.over], [2590, 2596, 2590], 'never sooner than the credits of this copy can start');
  for (const parts of [same, longer, shorter]) assert.equal(parts.toSkip(5)?.kind, 'intro');
  // More than 20 seconds apart: another cut, or a scene after the credits.
  for (const total of [2650, 2590]) {
    const other = made(total);
    assert.equal(other.over, total, 'over at its very end');
    assert.equal(other.toSkip(5), null, 'the intro does not go by itself');
    assert.equal(other.toOffer(5).kind, 'intro', 'but it has its button');
  }
  assert.equal(made(0).over, 0, 'no length yet');
  const withPreview = new Parts(route, 2700, { begun: true, parts: [...list, { kind: 'preview', start: 2619, end: 2695 }] });
  assert.deepEqual([withPreview.isOtherCut, withPreview.over], [false, 2595], 'a preview after the credits is known, so it is this cut');
  assert.equal(new Parts(route, 2619, { parts: [] }).over, 2619);
  assert.equal(new Parts(route, 2619, { parts: [list[0]] }).over, 2619, 'no credits known');
  // The list is made again as soon as the player knows the real length: a wish stays a wish.
  same.landed(60, 10);
  assert.equal(same.toSkip(10), null);
  const again = made(2620.4, { wanted: same.wanted, skipped: same.skipped });
  assert.equal(again.toSkip(10), null, 'nobody is thrown out of the intro they went back to');
  assert.equal(again.toOffer(10).kind, 'intro');
});

test('the first time: a button that has the focus on the TV', timed('view=tv&profile=alex&part=intro#/play/iron-meridian/1/1', async (page, wait) => {
  assert.equal(focused(page).textContent, 'Skip intro');
  wait(10000);
  assert.equal(time(page), '1:45', 'it is not skipped by itself');
  page.press('Enter');
  assert.equal(time(page), '2:20');
  assert.deepEqual([focused(page), one(page, '.player-offer').textContent], [null, '']);
}));

test('watched to its end the button leaves by itself', timed('view=tv&profile=alex&part=intro#/play/iron-meridian/1/1', async (page, wait) => {
  wait(44000);
  assert.ok(focused(page));
  wait(1000);
  assert.equal(focused(page), null);
  page.press('Enter');
  assert.equal(one(page, '.player-toggle').getAttribute('aria-label'), 'Play', 'OK pauses again');
}));

test('from the next episode on the intro goes by itself, says so, and can be watched after all', timed('view=tv&profile=alex&part=intro#/play/orbital-horizon/2/3', async (page, wait) => {
  assert.equal(time(page), '2:10');
  wait(1000);
  assert.equal(time(page), '3:35');
  assert.equal(one(page, '.player-offer').textContent, 'Intro skippedWatch it');
  assert.equal(focused(page), null, 'OK is still for pausing');
  page.press('ArrowUp');
  assert.equal(focused(page).textContent, 'Watch it');
  page.press('Enter');
  assert.equal(time(page), '2:10');
  wait(20000);
  assert.equal(time(page), '2:30', 'and it stays');
  assert.equal(one(page, '.player-offer').textContent, 'Skip intro');
}));

test('the message goes after a few seconds, and going back by hand is never undone', timed('view=desktop&profile=alex&part=intro#/play/orbital-horizon/2/3', async (page, wait) => {
  document.activeElement = document.body;
  wait(1000);
  wait(6000);
  assert.equal(one(page, '.player-offer').textContent, '');
  page.press('ArrowLeft');
  assert.equal(time(page), '3:31');
  assert.equal(one(page, '.player-part').textContent, 'Intro', 'the name of the part');
  wait(4000);
  assert.equal(time(page), '3:35');
  assert.equal(one(page, '.player-part').textContent, '');
}));

test('begun counts per show and per person, in any season', () => {
  store.profileId = 'alex';
  assert.ok(store.hasBegun({ id: 'orbital-horizon', s: 1, e: 5 }));
  store.addWatched({ id: 'iron-meridian', s: 1, e: 1 });
  assert.ok(!store.hasBegun({ id: 'iron-meridian', s: 1, e: 1 }), 'the same episode again is still the first');
  assert.ok(store.hasBegun({ id: 'iron-meridian', s: 3, e: 1 }));
  store.profileId = 'robin';
  assert.ok(!store.hasBegun({ id: 'iron-meridian', s: 3, e: 1 }));
});

test('ads go by themselves, also the first time', timed('view=phone&profile=robin&part=ad#/play/iron-meridian/1/1', async (page, wait) => {
  assert.equal(all(page, '.player-piece').length, 8);
  wait(1000);
  assert.equal(one(page, '.player-offer').textContent, 'Ad skippedWatch it');
}));

// Languages in order ---------------------------------------------------------------------

const list = (page) => one(page, '.ask-buttons').querySelectorAll('button').map((b) => b.textContent);
const line = (page, at) => all(page, '.setting')[at];

test('languages in order: add, move, remove, and the last audio language stays', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start(`view=${view}&profile=alex#/settings`);
    const tap = (text) => press(page, text, '.ask');
    line(page, 3).click();
    assert.deepEqual(list(page), ['1. Original language', 'Add a language'], view);
    tap('1. ');
    assert.deepEqual(list(page), ['Back']);
    assert.match(one(page, '.ask').textContent, /One language has to stay/);
    tap('Back');
    tap('Add');
    tap('Dutch');
    assert.deepEqual(list(page), ['1. Original language', '2. Dutch', 'Add a language']);
    tap('2. ');
    assert.deepEqual(list(page), ['Move up', 'Remove']);
    tap('Move up');
    assert.deepEqual(store.me.options.audio, ['nl', 'original']);
    page.press('Escape');
    assert.equal(one(page, '.ask'), null);
    assert.equal(line(page, 3).textContent, 'AudioDutch, Original language');
    line(page, 3).click();
    tap('2. ');
    tap('Remove');
    assert.deepEqual(JSON.parse(page.stored.get('couch-preview-settings')).alex.audio, ['nl']);
    fresh();
  }
});

test('subtitles follow their language until they change the list, and can be off as a whole', async () => {
  const page = await start('view=tv&profile=alex#/settings');
  assert.equal(line(page, 4).textContent, 'SubtitlesEnglish');
  line(page, 0).click();
  press(page, 'Nederlands', '.ask');
  assert.equal(line(page, 4).textContent, 'OndertitelingNederlands, Engels');
  line(page, 4).click();
  press(page, 'Zet ondertiteling uit', '.ask');
  assert.equal(focused(page).textContent, 'Zet ondertiteling aan', 'still on the same line');
  assert.equal(line(page, 4).textContent, 'OndertitelingUit');
  page.press('Enter');
  assert.equal(line(page, 4).textContent, 'OndertitelingNederlands, Engels');
  page.press('ArrowUp', 'ArrowUp', 'ArrowUp', 'Enter');
  assert.deepEqual(list(page), ['Omlaag', 'Verwijderen']);
  page.press('Escape');
  assert.equal(focused(page).textContent, '1. Nederlands', 'Back goes to the list first');
  page.press('Escape');
  assert.ok(!one(page, '.ask') && one(page, '.me'));
});

test('desktop: a language can be dragged to another place', timed('view=desktop&profile=alex#/settings', async (page, wait) => {
  line(page, 4).click();
  const nodes = one(page, '.ask-buttons').querySelectorAll('button');
  for (const n of nodes) n.offsetHeight = 44;
  nodes[0].fire('pointerdown', { clientY: 100, button: 0, pointerType: 'mouse' });
  nodes[0].fire('pointermove', { clientY: 150 });
  nodes[0].fire('pointerup', { clientY: 150 });
  wait(0);
  assert.deepEqual(store.me.options.subtitles, ['en', 'nl']);
  assert.deepEqual(list(page).slice(0, 2), ['1. English', '2. Dutch']);
}, { settings: { subtitles: ['nl', 'en'] } }));

test('odd lists in storage become what everyone starts with, and older settings are still read', () => {
  assert.deepEqual([['xx', 7, null], [], ['nl', 'nl', 'constructor']].map((audio) => readOptions({ audio }).audio), [['original'], ['original'], ['nl']]);
  assert.deepEqual(readOptions({ subtitles: [] }).subtitles, []);
  assert.equal(readOptions({ subtitles: { length: 3 } }).subtitles, null);
  const old = readOptions({ audio: 'de', subtitles: 'fr' });
  assert.deepEqual([old.audio, old.subtitles, old.subtitlesOn], [['de'], ['fr'], true]);
  assert.equal(readOptions({ subtitles: 'off' }).subtitlesOn, false);
  const picks = JSON.parse('{"orbital-horizon":{"audio":"xx","subtitles":"off","more":1},"<b>":{"audio":"nl"},"__proto__":{"audio":"nl"},"sintel":null,"farther-light":{"audio":"nl"}}');
  assert.deepEqual(readOptions({ picks }).picks, { 'orbital-horizon': { subtitles: 'off' }, 'farther-light': { audio: 'nl' } });
});

test('download: on desktop and phone, named with episode for series, and never on the TV', timed('view=desktop&profile=alex#/title/orbital-horizon', async (page, wait) => {
  const node = one(page, '.btn-download');
  assert.deepEqual([node.textContent, node.getAttribute('aria-label')], ['Download S2 E3', 'Download S2 E3']);
  const buttons = one(page, '.stage-actions').children;
  assert.match(buttons[buttons.indexOf(node) - 1].textContent, /^Watched/);
  assert.match(buttons[buttons.indexOf(node) - 2].textContent, /^Not for me/);
  assert.match(buttons[buttons.indexOf(node) - 3].textContent, /^Save/);
  node.click();
  node.click();
  assert.deepEqual(all(page, '.notice').map((n) => n.textContent), ['In the app, “Orbital Horizon S2 E3” would now download to this device.']);
  wait(4500);
  assert.equal(one(page, '.notice'), null);
  const phoneSintel = await start('view=phone&profile=alex#/title/sintel');
  assert.equal(all(phoneSintel, '.btn-download').length, 1);
  assert.equal(one(phoneSintel, '.btn-download').textContent, 'Download');
  assert.equal(all(await start('view=tv&profile=alex#/title/sintel'), '.btn-download').length, 0);
}));

// The loading screen and the faces -----------------------------------------------------------

test('three takes of the loading screen, each with one face', async () => {
  for (const [wait, inside] of [['1', '.avatar'], ['2', '.wait-peek'], ['3', '.wait-corn'], ['7', '.wait-peek'], ['constructor', '.wait-peek']]) {
    const page = await start(`view=tv&profile=sam&find=20&wait=${wait}#/title/sintel`);
    page.press('Enter');
    const scene = one(page, '.loading');
    assert.deepEqual(scene.querySelectorAll('.animal').map((n) => n.dataset.animal), ['owl'], wait);
    assert.ok(scene.querySelector(inside), wait);
    assert.equal(scene.querySelectorAll('.logo, .logo-text').length, wait === '1' ? 0 : 1);
    assert.equal(scene.querySelectorAll('.popcorn').length, wait === '3' ? 4 : 0);
    assert.match(scene.textContent, /We’re finding it for you\. This can take a minute\./);
  }
});

const moving = (node) => (document.animations ?? []).filter((a) => node.contains(a.target));

test('the selected face greets once, in time, and the others stay still', timed('view=tv', async (page, wait) => {
  const [first, second, third] = all(page, '.person');
  assert.deepEqual(moving(first).map((a) => a.target.className), ['animal-head', 'animal-eye-left', 'animal-eye-right']);
  assert.ok(moving(first).every((a) => a.options.duration < 700));
  assert.equal(moving(second).length + moving(third).length, 0);
  page.press('ArrowRight');
  assert.ok(moving(second).length);
  assert.ok(moving(first).every((a) => a.playState !== 'running' || a.options.duration <= 120), 'the first glides back');
  const before = moving(first).length;
  wait(20000);
  assert.deepEqual([moving(first).length, moving(third).length], [before, 0]);
  for (const { frames } of document.animations) for (const f of frames) if (f.transform) assert.match(f.transform, /^(none|(rotate|scale|scaleY)\([^()]*\))$/, 'turn and scale only');
}));

test('each animal has its own habit, and nothing runs once the page is gone', async (t) => {
  for (const [id, habit] of [['alex', 'animal-ear-left'], ['sam', 'animal-eye-left'], ['robin', 'animal-eye-left']]) {
    await t.test(id, timed(`view=tv&profile=${id}#/settings`, async (page, wait) => {
      const face = one(page, '.me');
      // Large and alive: hello, a look around, a blink, its habit, with short pauses.
      assert.equal(moving(face).length, 3, 'the head and both eyes say hello');
      wait(1815);
      assert.equal(moving(face)[3].target.className, 'animal-look', 'it looks around');
      wait(2365);
      assert.equal(moving(face).length, 6, 'a blink');
      wait(2035);
      assert.equal(moving(face)[6].target.className, habit);
      assert.equal(moving(one(page, '.rail')).length, 0, 'the small face in the menu is still');
      page.press('Escape');
      const count = document.animations.length;
      wait(30000);
      assert.equal(document.animations.slice(count).filter((a) => /animal/.test(a.target.className)).length, 0);
    }));
  }
});

test('choosing someone: home is there at once, and the face nods while the screen fades', timed('view=tv', async (page, wait) => {
  page.press('Enter');
  assert.ok(one(page, '.rows'), 'home');
  const old = one(page, '.opening');
  assert.ok(old.classList.contains('is-leaving'));
  const nod = moving(old).filter((a) => a.playState === 'running' && a.target.className === 'animal-head');
  assert.ok(nod.length === 1 && nod[0].options.duration <= 420);
  page.press('ArrowRight');
  assert.ok(!old.contains(document.activeElement), 'the keys are for home');
  wait(420);
  assert.equal(one(page, '.opening'), null);
}));

test('phone: only the last person moves. Desktop: pointing selects', async () => {
  const [first, second] = all(await start('view=phone'), '.person');
  assert.ok(moving(first).length && !moving(second).length);
  const others = all(await start('view=desktop'), '.person');
  others[2].fire('mouseenter');
  assert.ok(moving(others[2]).length && !moving(others[1]).length);
});

test('three moments can be frozen, and reduced motion has none', async () => {
  for (const [moment, at] of [[1, 265], [2, 120], [3, 165]]) {
    const held = moving(one(await start(`view=tv&face=${moment}`), '.opening'));
    assert.ok(held.length && held.every((a) => a.playState === 'paused' && a.currentTime === at), String(moment));
  }
  const page = install({ url: `${BASE}&view=tv` });
  globalThis.matchMedia = (query) => ({ matches: query.includes('reduced-motion') });
  await import(`../site/js/main.js?player=${run++}`);
  page.press('ArrowRight', 'Enter');
  assert.deepEqual((document.animations ?? []).filter((a) => /animal/.test(a.target.className)), []);
  assert.equal(one(page, '.opening'), null, 'and no fade');
});

test('TV search: pure black, nothing of the page behind can be seen', () => {
  const css = readFileSync(new URL('../site/css/tv.css', import.meta.url), 'utf8');
  assert.match(css, /\.tv\.is-search \{ background: #000; \}/);
});
