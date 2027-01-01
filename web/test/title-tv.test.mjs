// The title page on a television: where its buttons stand, and which pictures are asked for while the remote is still on them.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { setLevel } from '../site/js/motion.js';
import { store } from '../site/js/store.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(fn, what) {
  const end = Date.now() + 3500;
  while (Date.now() < end) {
    if (fn()) return;
    await waitMs(15);
  }
  throw new Error(`waited in vain: ${what}`);
}

let svc;
let seq = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => { setLevel('none'); });

// place: where a button stands, the way a real browser says it. Without it there is no layout at all.
async function openTitle(id, { place = null } = {}) {
  const token = svc.issueToken('maple');
  const page = install({ url: `${svc.origin}/?view=tv&profile=maple-nora#/title/${id}` });
  page.stored.set('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  Object.assign(store, { query: '', genre: null });
  if (place) {
    const make = document.createElement;
    document.createElement = (tag, ...rest) => {
      const node = make.call(document, tag, ...rest);
      if (tag === 'button') {
        Object.defineProperty(node, 'offsetWidth', { get: () => 220 });
        Object.defineProperty(node, 'offsetTop', { get: () => place(node) });
      }
      return node;
    };
  }
  await import(`../site/js/main.js?titletv=${seq++}`);
  await waitUntil(() => page.screen.querySelector('.stage-actions')?.querySelectorAll('button').length === 4, 'four buttons');
  return page;
}

const focused = (page) => page.screen.querySelector('.is-focus');
const words = (page) => page.screen.querySelector('.stage-actions').querySelectorAll('button').map((b) => b.textContent);
const pictures = (row) => row.querySelectorAll('img').filter((img) => img.dataset.src);
const episodes = (page) => pictures(page.screen.querySelector('.row-episodes'));

test('buttons that stand on one line are one line for the remote too, however long their words are', async () => {
  const page = await openTitle('series-2002', { place: () => 0 });
  assert.match(words(page)[0], /^Continue S1 E2/);
  assert.equal(page.screen.querySelector('.tv').classList.contains('has-two-action-lines'), false, 'nothing moves up for a line that is not there');
  for (const word of ['Save', 'Not for me', 'Watched']) {
    page.press('ArrowRight');
    assert.equal(focused(page).textContent.replace('Saved', 'Save'), word, 'to the right is the button to the right');
  }
  page.press('ArrowDown');
  assert.match(focused(page).textContent, /^Season/, 'one down leaves the buttons');
});

test('buttons that really go on under the first line are two lines for the remote', async () => {
  const page = await openTitle('series-2002', { place: (node) => (node.textContent === 'Watched' ? 74 : 0) });
  assert.ok(page.screen.querySelector('.tv').classList.contains('has-two-action-lines'));
  page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Watched');
});

test('the episodes under the buttons have their picture while the remote is still on the buttons', async () => {
  for (const place of [() => 0, (node) => (node.textContent === 'Watched' ? 74 : 0)]) {
    const page = await openTitle('series-2002', { place });
    await waitUntil(() => episodes(page).length === 2, 'two episodes with a picture');
    assert.match(focused(page).textContent, /^Continue S1 E2/);
    assert.deepEqual(episodes(page).map((img) => img.hasAttribute('src')), [true, true], 'on the buttons');
    page.press('ArrowDown');
    assert.deepEqual(episodes(page).map((img) => img.hasAttribute('src')), [true, true], 'one further down');
  }
});

test('"More like this" under the buttons of a film has its pictures, also when somebody is halfway in it', async () => {
  for (const place of [() => 0, (node) => (node.textContent === 'Watched' ? 74 : 0)]) {
    const page = await openTitle('movie-2001', { place });
    const more = () => page.screen.querySelectorAll('.row').find((row) => row.dataset.row === 'more');
    await waitUntil(() => more() && pictures(more()).length > 0, 'a row with more like this');
    assert.ok(pictures(more())[0].hasAttribute('src'), 'on the buttons');
  }
});

test('pictures further down than the next row still wait, for the speed of a television', async () => {
  const page = await openTitle('series-2002', { place: () => 0 });
  await waitUntil(() => episodes(page).length === 2, 'two episodes with a picture');
  const rows = page.screen.querySelectorAll('.row').filter((row) => pictures(row).length);
  assert.ok(rows.length >= 2, `rows with pictures: ${rows.length}`);
  for (const row of rows.slice(2)) assert.equal(pictures(row).some((img) => img.hasAttribute('src')), false);
});
