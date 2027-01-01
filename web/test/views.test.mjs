// Runs the real start-up code and all three views against the small stand-in browser.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { PROFILES } from '../site/data/profiles.js';
import { CATALOG } from '../site/data/catalog.js';
import { enableDemo } from '../site/js/demo.js';
import { languages, registerLanguage } from '../site/js/language.js';
import { duration, ratingOf, title } from '../site/js/library.js';
import { photoLines } from '../site/js/opening.js';
import { store } from '../site/js/store.js';

enableDemo();
registerLanguage('nl', JSON.parse(readFileSync(new URL('../site/lang/nl.json', import.meta.url), 'utf8')));

let run = 0;
async function start(options) {
  // Searches take no time here, unless a test asks for it.
  const [path, hash = ''] = options.url.split('#');
  const withDemo = /[?&]demo=/.test(path) ? path : `${path}${path.includes('?') ? '&' : '?'}demo=1&trailers=on`;
  const page = install({ ...options, url: `${withDemo}${/[?&]find=/.test(withDemo) ? '' : '&find=0'}#${hash}` });
  Object.assign(store, { query: '', genre: null }); // the store outlives a page here, unlike in a browser
  await import(`../site/js/main.js?run=${run++}`);
  return page;
}
const focused = (page) => page.screen.querySelector('.is-focus');
const heading = (page) => { let n = focused(page); while (n && !n.classList.contains('row')) n = n.parentNode; return n?.querySelector('h2').textContent; };
const home = (id, view = 'tv') => ({ url: `http://127.0.0.1/?view=${view}&chrome=1&profile=${id}#/home` });
const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
const settle = () => new Promise((r) => realTimeout(r, 0));
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };
afterEach(() => { if (document.watcher) document.watcher = null; });

test('TV opens on Who is watching with Continue focused, and OK leads to Continue watching', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv' });
  assert.equal(focused(page).textContent, 'Continue as Alex');
  page.press('Enter');
  assert.equal(heading(page), 'Continue watching');
  assert.equal(focused(page).getAttribute('aria-label').split(',')[0], 'Orbital Horizon');
});

test('the rail is reachable from every row of every Home, and Back closes it first', async () => {
  for (const p of PROFILES) {
    const page = await start(home(p.id));
    const rail = page.screen.querySelector('.rail');
    const seen = new Set();
    for (let i = 0; i < 30; i++) {
      const name = heading(page) ?? 'main';
      seen.add(name);
      page.press('ArrowRight', 'ArrowLeft', 'ArrowLeft');
      assert.ok(rail.classList.contains('is-open'), `${p.id}: ${name}`);
      page.press('Escape');
      assert.ok(!rail.classList.contains('is-open'));
      assert.equal(heading(page) ?? 'main', name);
      page.press('ArrowDown');
    }
    assert.ok(seen.has('That is everything for now'), `${p.id} has no clean end`);
    assert.ok(seen.has('A movie for tonight'));
    assert.ok(seen.size >= 9);
  }
});

test('leaving and coming back: the same person returns to the same card, another does not', async () => {
  const page = await start(home('alex'));
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown', 'ArrowRight', 'ArrowRight');
  const row = heading(page);
  const label = focused(page).getAttribute('aria-label');
  assert.notEqual(row, 'Continue watching');
  page.leave.click();
  assert.equal(focused(page).textContent, 'Continue as Alex');
  page.press('Enter');
  assert.equal(heading(page), row);
  assert.equal(focused(page).getAttribute('aria-label'), label);

  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  page.press('ArrowRight', 'Enter');
  assert.equal(heading(page), 'Continue watching');
  assert.match(focused(page).getAttribute('aria-label'), /^Iron Meridian/);
  assert.equal(JSON.parse(page.stored.get('couch-preview-session')).profileId, 'sam');
});

test('the mock player comes back at the same second, also after a reload', async () => {
  const page = await start(home('alex'));
  page.press('Enter', 'Enter', 'ArrowRight', 'ArrowRight', 'ArrowRight');
  const time = page.screen.querySelector('.player-time').textContent;
  page.leave.click();
  page.press('Enter');
  assert.equal(page.screen.querySelector('.player-time').textContent, time);
  assert.ok(page.screen.querySelector('.player-note').textContent.includes('design preview'));
  const session = JSON.parse(page.stored.get('couch-preview-session'));

  const again = await start({ url: 'http://127.0.0.1/?view=tv', session });
  again.press('Enter');
  assert.equal(again.screen.querySelector('.player-time').textContent, time);
  again.press('Escape');
  assert.ok(again.screen.querySelector('.stage'));
});

test('a broken stored session is ignored', async () => {
  for (const session of [{ profileId: 'nobody' }, { profileId: 'sam', at: 1, stack: [{ route: { name: 'title', id: 'nope' } }] }, 7]) {
    const page = await start({ url: 'http://127.0.0.1/?view=tv', session });
    assert.equal(focused(page).textContent, 'Continue as Alex');
  }
});

test('with nothing in progress Home starts on the featured set, and it turns', async () => {
  const page = await start(home('robin'));
  await settle();
  const name = () => page.screen.querySelector('.stage-info').querySelector('img').getAttribute('alt');
  const first = name();
  assert.match(focused(page).textContent, /^Play/);
  page.press('ArrowRight');
  assert.notEqual(name(), first);
  page.press('ArrowLeft');
  assert.equal(name(), first);
  page.press('ArrowLeft');
  assert.ok(page.screen.querySelector('.rail').classList.contains('is-open'));
});

test('up from the first row reaches the main button of the same title', async () => {
  const page = await start(home('alex'));
  page.press('ArrowUp');
  assert.match(focused(page).textContent, /^Continue S2 E3/);
  page.press('Enter');
  assert.match(page.screen.querySelector('.player').textContent, /Orbital Horizon/);
});

test('TV series page: seasons, episodes and Save', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/title/iron-meridian' });
  page.press('ArrowRight', 'Enter');
  assert.equal(focused(page).textContent, 'Saved');
  page.press('ArrowDown', 'ArrowRight', 'ArrowDown');
  assert.match(focused(page).textContent, /^1\. /);
  page.press('Enter');
  assert.match(page.screen.querySelector('.player').textContent, /S2 E1/);
  page.press('Escape');
  assert.match(focused(page).textContent, /^1\. /);
});

test('OK on Continue watching plays at once, OK on any other card opens its page with Play focused', async () => {
  const page = await start(home('alex'));
  page.press('Enter');
  assert.match(page.screen.querySelector('.player').textContent, /Orbital Horizon/);
  page.press('Escape');
  assert.equal(heading(page), 'Continue watching');
  page.press('ArrowDown', 'Enter');
  assert.ok(!page.screen.querySelector('.player'));
  assert.match(focused(page).textContent, /^Play/);
  page.press('Escape');
  assert.equal(heading(page), 'Movies for you');
});

test('down in the TV player reaches the buttons, and the episodes beside Play', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/play/orbital-horizon/2/3' });
  page.press('ArrowDown');
  assert.equal(focused(page).getAttribute('aria-label'), 'Pause');
  page.press('ArrowRight', 'Enter');
  assert.match(page.screen.querySelector('.player-top').textContent, /S2 E4/);
  page.press('Escape');
  assert.equal(heading(page), 'Continue watching');
});

test('TV search is pure black with field and wall always in view, and each Back peels off one layer', async () => {
  const page = await start(home('alex'));
  const tv = page.screen.querySelector('.tv');
  page.press('ArrowDown', 'ArrowRight', 'ArrowRight');
  page.press('ArrowLeft', 'ArrowLeft');
  const place = [heading(page), focused(page).getAttribute('aria-label')];
  page.press('ArrowLeft', 'ArrowDown', 'Enter');
  assert.equal(tv.querySelector('.below'), null, 'pure black: nothing of the page behind it');
  assert.equal(tv.querySelector('.keys'), null, 'no on-screen keyboard');
  assert.equal(tv.querySelectorAll('.search-word').length, 6);
  const input = tv.querySelector('.tv-field-input');
  input.value = 'charge';
  input.fire('input');
  assert.equal(tv.querySelectorAll('.search-word').length, 0);
  page.press('ArrowRight');
  assert.equal(focused(page).getAttribute('aria-label'), 'Charge');
  page.press('Enter', 'Escape');
  assert.equal(focused(page).getAttribute('aria-label'), 'Charge');
  assert.equal(tv.querySelector('.tv-field').classList.contains('is-open'), false, 'coming back does not reopen keyboard');
  page.press('Escape');
  assert.ok(tv.querySelector('.search-menu'));
  assert.equal(focused(page), tv.querySelector('.tv-field'));
  assert.equal(tv.querySelector('.tv-field-input').value, 'charge');
  page.press('Escape');
  assert.equal(tv.querySelector('.search-menu'), null);
  assert.deepEqual([heading(page), focused(page).getAttribute('aria-label')], place);
});

test('TV search: picking a genre word moves to its titles, Back returns to left, Back returns to genres', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/search' });
  // From field (row 0): Down -> first word, Down x2 -> third genre word
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown');
  const word = focused(page).textContent;
  assert.ok(focused(page).classList.contains('search-word'));
  page.press('Enter');
  assert.equal(heading(page), word);
  assert.equal(page.screen.querySelector('.tv-field-input').value, word);
  assert.ok(focused(page).classList.contains('card'));
  page.press('Escape'); // back to left
  assert.ok(!focused(page).classList.contains('card'));
  page.press('Escape'); // back to empty search, focused on the genre word
  assert.equal(focused(page).textContent, word);
  page.press('Escape'); // leaves Search
  assert.equal(page.screen.querySelector('.search-menu'), null);
});

test('desktop and phone search peel off one layer at a time too', async () => {
  for (const view of ['desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=sam#/search` });
    assert.ok(page.screen.querySelector('.below').querySelectorAll('.card').length > 10);
    page.screen.querySelector('.genre').click();
    const menu = page.screen.querySelector('.search-menu');
    assert.ok(menu.classList.contains('is-deep'));
    page.press('Escape');
    assert.ok(!menu.classList.contains('is-deep'));
    page.press('Escape');
    assert.equal(page.screen.querySelector('.search-menu'), null);
    assert.ok(page.screen.querySelectorAll('.card').length > 10);
  }
});

test('every screen draws in every view for every profile', async () => {
  const routes = ['home', 'me', 'settings', 'face', 'pick', 'saved', 'search', 'live', 'about', 'title/charge', 'title/caminandes', 'title/epoque-of-light', 'play/charge', 'play/caminandes/1/1', 'channel/matinee'];
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const p of PROFILES) {
      for (const route of routes) {
        const page = await start({ url: `http://127.0.0.1/?view=${view}&chrome=0&profile=${p.id}#/${route}` });
        assert.ok(page.screen.querySelectorAll('button').length > 0, `${view} ${route}`);
        assert.ok(!/undefined|null|NaN/.test(page.screen.textContent), `${view} ${route}`);
        for (const key of ['ArrowDown', 'ArrowRight', 'ArrowUp', 'ArrowLeft']) page.press(key);
        document.watcher?.fn([{ isIntersecting: true }]);
      }
    }
    const page = await start({ url: `http://127.0.0.1/?view=${view}&chrome=0` });
    page.screen.querySelector('.person').click();
    assert.ok(page.screen.querySelectorAll('.card').length > 10, view);
  }
});

test('no card carries a type label', async () => {
  const page = await start(home('sam'));
  for (const card of page.screen.querySelectorAll('.card')) assert.equal(card.textContent, '');
});

const timed = async (t, url, body) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await body(await start({ url }), (ms) => t.mock.timers.tick(ms));
};
const youtube = (page, info) => page.window.fire('message', { origin: 'https://www.youtube-nocookie.com', source: null, data: JSON.stringify({ event: 'infoDelivery', info }) });
// The loading screen that is up. One that is fading away over the player does not count.
const loading = (page) => page.screen.querySelectorAll('.loading').find((n) => !n.classList.contains('is-leaving')) ?? null;
const words = (page) => loading(page)?.querySelector('.loading-words').textContent ?? null;
const WAITING = /, Alex\??We’re finding it for you\. This can take a minute\.$/;
const playing = (page) => Boolean(page.screen.querySelector('.player'));

test('Play before a version is ready: the loading screen shows, then the movie takes over by itself', async (t) => {
  for (const view of ['tv', 'desktop', 'phone']) {
    await t.test(view, (sub) => timed(sub, `http://127.0.0.1/?view=${view}&profile=alex&find=20#/title/sintel`, async (page, wait) => {
      wait(15000);
      assert.equal(words(page), null, 'nothing shows during a background search');
      page.screen.querySelectorAll('.btn-main')[0].click();
      assert.ok(!playing(page));
      assert.match(words(page), WAITING);
      assert.equal(page.screen.querySelector('iframe'), null, 'no trailer');
      assert.equal(loading(page).querySelector('.animal').dataset.animal, 'fox');
      wait(4000);
      assert.ok(!playing(page));
      wait(1000);
      assert.ok(playing(page), 'the page had a head start of 15 seconds');
      assert.equal(words(page), null);
    }));
  }
});

test('Play with a version ready starts at once', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex&find=20#/title/sintel', async (page, wait) => {
  wait(20000);
  page.press('Enter');
  assert.ok(playing(page));
}));

test('nothing found: one sentence, Try again and Back', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex&find=5&nothing=1#/title/orbital-horizon', async (page, wait) => {
  page.press('Enter');
  assert.match(words(page), WAITING);
  wait(5000);
  assert.equal(words(page), 'We can’t find this episode right now.Try againBackSomething is wrong');
  assert.equal(page.screen.querySelector('.loading-buttons').querySelector('.is-focus').textContent, 'Try again');
  page.press('Enter');
  assert.match(words(page), WAITING);
  wait(5000);
  page.press('ArrowRight', 'Enter');
  assert.equal(words(page), null);
  assert.ok(!playing(page));
  assert.match(focused(page).textContent, /^Continue S2 E3/);
}));

test('Who is watching already looks for the first Continue watching title, and only that one', (t) => timed(t, 'http://127.0.0.1/?view=tv&find=20', async (page, wait) => {
  wait(20000);
  page.press('Enter', 'ArrowRight', 'Enter');
  assert.ok(!playing(page), 'the second one was not looked for yet');
  page.press('Escape', 'ArrowLeft', 'Enter');
  assert.ok(playing(page));
}));

test('choosing a profile looks for three at the same time, and an open title page does not stop them', (t) => timed(t, 'http://127.0.0.1/?view=tv&find=20', async (page, wait) => {
  page.press('ArrowRight', 'Enter', 'ArrowDown', 'Enter');
  assert.ok(page.screen.querySelector('.tv').querySelector('.stage'));
  wait(20000);
  page.press('Enter');
  assert.ok(playing(page), 'the title page was looked for as well');
  page.press('Escape', 'Escape');
  assert.equal(heading(page), 'Movies for you');
  page.press('ArrowUp');
  for (const name of [/Iron Meridian/, /Wing It!/, /Fathom Line/]) {
    page.press('Enter');
    assert.ok(playing(page), String(name));
    assert.match(page.screen.querySelector('.player').textContent, name);
    page.press('Escape', 'ArrowRight');
  }
}));

test('the next episode is ready by the time it is wanted, another one gets the loading screen', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex&find=20#/play/orbital-horizon/2/3', async (page, wait) => {
  assert.ok(playing(page));
  wait(20000);
  page.press('ArrowDown', 'ArrowRight', 'Enter');
  assert.match(page.screen.querySelector('.player-top').textContent, /S2 E4/);
  page.press('ArrowDown', 'ArrowDown', 'ArrowRight', 'Enter');
  assert.match(words(page), WAITING);
  page.press('Escape');
  assert.equal(words(page), null);
  assert.match(page.screen.querySelector('.player-top').textContent, /S2 E4/);
}));

test('a focused card is looked up after its trailer played for 5 seconds, and dropped when focus moves on', async (t) => {
  const lookUp = async (page, wait) => {
    page.press('ArrowDown');
    wait(260);
    await settle();
    wait(2740);
    page.window.fire('message', { origin: 'https://www.youtube-nocookie.com', source: null, data: '{"event":"infoDelivery","info":{"playerState":1,"currentTime":4.2,"duration":140}}' });
    assert.equal(document.querySelector('#trailer').textContent, 'playing');
    wait(5000);
    wait(15000);
  };
  const url = 'http://127.0.0.1/?view=tv&profile=alex&find=20#/home';
  await t.test('stays', (sub) => timed(sub, url, async (page, wait) => {
    await lookUp(page, wait);
    page.press('Enter', 'Enter');
    assert.ok(!playing(page));
    wait(5000);
    assert.ok(playing(page), 'the head start counts');
  }));
  await t.test('moves on', (sub) => timed(sub, url, async (page, wait) => {
    await lookUp(page, wait);
    page.press('ArrowRight', 'ArrowLeft', 'Enter', 'Enter');
    wait(19000);
    assert.ok(!playing(page), 'the search started again from zero');
    wait(1000);
    assert.ok(playing(page));
  }));
});

test('the preview bar says why a trailer did not play', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/title/sintel', async (page, wait) => {
  const state = () => document.querySelector('#trailer').textContent;
  await settle();
  wait(3000);
  assert.equal(state(), 'loading');
  wait(9000);
  assert.equal(state(), 'failed: no answer from YouTube in 9 seconds');
}));

test('visible text says movie, never film', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const route of ['home', 'settings', 'saved', 'pick', 'search', 'about', 'title/sintel']) {
      const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=robin#/${route}` });
      for (const n of page.screen.querySelectorAll('h1, h2, button, p, input')) {
        if (n.classList.contains('synopsis')) continue;
        assert.doesNotMatch(`${n.textContent} ${n.getAttribute('placeholder') ?? ''}`, /\bfilms?\b/i, `${view} ${route}`);
      }
    }
  }
});

test('a search of zero seconds never shows the loading screen, and nothing found still gets its sentence', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex&find=0#/play/charge' });
  page.press('ArrowDown', 'Enter');
  assert.equal(words(page), null);
  const none = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex&find=0&nothing=1#/title/sintel' });
  none.press('Enter');
  assert.match(words(none), /^We can’t find this movie/);
  none.press('Enter');
  assert.match(words(none), /^We can’t find this movie/);
});

test('the title page: rating and length, buttons, synopsis, then one quiet line', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/title/orbital-horizon` });
    const text = page.screen.querySelector(view === 'phone' ? '.title-text' : '.stage-text');
    assert.equal(text.querySelector('.length').children[0].className, 'rating', 'also for a started title');
    assert.match(text.textContent, /episodes leftContinue S2 E3.+Save.+2023 · .+ · Nora Lind/);
    assert.equal(text.querySelectorAll('.quiet').length, 1);
  }
});

test('the phone hero says only logo, length, progress and button, with a rating and the genres for what was not started', async () => {
  const parts = (page) => page.screen.querySelector('.slide-text').children.map((n) => n.className.trim());
  const started = await start(home('alex', 'phone'));
  assert.deepEqual(parts(started), ['logo', 'length', 'bar', 'btn btn-main']);
  assert.equal(started.screen.querySelector('.hero').querySelector('.rating'), null);
  const fresh = await start(home('robin', 'phone'));
  assert.deepEqual(parts(fresh), ['logo', 'length', 'kinds quiet', 'btn btn-main']);
  assert.ok(fresh.screen.querySelector('.slide-text').querySelector('.rating'));
});

test('cards never carry a rating', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start(home('sam', view));
    for (const card of page.screen.querySelectorAll('.card')) assert.equal(card.querySelector('.rating'), null);
  }
});

test('the still covers the trailer until it really runs, before the end cards, and when focus leaves', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/title/sintel', async (page, wait) => {
  const alive = () => page.screen.querySelector('.stage').classList.contains('is-trailer');
  await settle();
  wait(3000);
  youtube(page, { playerState: 3, currentTime: 0, duration: 140 });
  youtube(page, { playerState: 1, currentTime: 0.2 });
  assert.ok(!alive(), 'playing, but not steady yet');
  youtube(page, { currentTime: 3.7 });
  assert.ok(!alive(), 'YouTube’s own pause button is over it for 3.6 seconds');
  youtube(page, { currentTime: 4.1 });
  assert.ok(alive());
  youtube(page, { currentTime: 119 });
  assert.ok(alive());
  youtube(page, { currentTime: 121 });
  assert.ok(!alive(), 'gone before the end cards');
  assert.ok(page.screen.querySelector('iframe'), 'the video runs on while the still fades in');
  wait(450);
  assert.equal(page.screen.querySelector('iframe'), null);
}));

test('a trailer that tells nothing about the time comes out a little later by itself', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/title/sintel', async (page, wait) => {
  const alive = () => page.screen.querySelector('.stage').classList.contains('is-trailer');
  await settle();
  wait(3000);
  youtube(page, { playerState: 1 });
  wait(5499);
  assert.ok(!alive());
  wait(1);
  assert.ok(alive());
}));

test('who presses the Trailer button sees it after one second, YouTube’s own pause button and all', async (t) => {
  for (const view of ['desktop', 'phone']) {
    await t.test(view, (sub) => timed(sub, `http://127.0.0.1/?view=${view}&profile=alex#/title/sintel`, async (page, wait) => {
      const alive = () => page.screen.querySelectorAll('.is-trailer').length > 0;
      const press = () => page.screen.querySelector('.btn-trailer').click();
      await settle();
      press();
      youtube(page, { playerState: 1, currentTime: 0.2, duration: 140 });
      assert.ok(!alive());
      youtube(page, { currentTime: 1.1 });
      assert.ok(alive());
      press();
      assert.ok(!alive(), 'the button stops it');
      wait(450);
      press();
      youtube(page, { playerState: 1 });
      wait(2499);
      assert.ok(!alive());
      wait(1);
      assert.ok(alive(), 'without news about the time');
    }));
  }
});

test('the still returns when focus moves on', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/home', async (page, wait) => {
  const stage = page.screen.querySelector('.stage');
  page.press('ArrowDown');
  wait(260);
  await settle();
  wait(2740);
  youtube(page, { playerState: 1, currentTime: 4.2, duration: 140 });
  assert.ok(stage.classList.contains('is-trailer'));
  page.press('ArrowRight');
  assert.ok(!stage.classList.contains('is-trailer'));
  wait(450);
  assert.equal(page.screen.querySelector('iframe'), null);
}));

test('the takeover says only logo, rating, length, genres, two lines of the synopsis and the button', async () => {
  for (const view of ['tv', 'desktop']) {
    const page = await start(home('robin', view));
    const text = page.screen.querySelector('.stage-text');
    if (view === 'tv') page.press('ArrowDown'); else page.screen.querySelector('.card').focus();
    const t = CATALOG.find((x) => x.name === (view === 'tv' ? focused(page) : document.activeElement).getAttribute('aria-label'));
    await new Promise((r) => realTimeout(r, 330));
    assert.equal(text.querySelector('.length').textContent, `${ratingOf(t)}${duration(t.runtime)}`, view);
    assert.equal(text.querySelector('.kinds').textContent, t.genres.slice(0, 3).join(', '), view);
    assert.equal(text.textContent, `${ratingOf(t)}${duration(t.runtime)}${t.genres.slice(0, 3).join(', ')}${t.synopsis}Play${view === 'desktop' ? 'Trailer' : ''}`, view);
    assert.deepEqual(text.children.filter((n) => !n.hidden && n.children.length).map((n) => n.className).filter((c) => c !== 'stage-dots'), ['stage-info', 'stage-line', 'stage-actions'], view);
    assert.ok(text.querySelector('.stage-line').children[0].classList.contains('lines-2'));
    assert.equal(text.querySelector('.length').children[0].getAttribute('aria-label'), `Rated ${ratingOf(t)} out of 5`);
    assert.ok(!text.classList.contains('has-no-line'));
  }
});

test('a started title and one without a synopsis leave the text out and close the gap', async () => {
  for (const view of ['tv', 'desktop']) {
    const page = await start(home('alex', view));
    const text = page.screen.querySelector('.stage-text');
    assert.match(text.textContent, /^\d+m · 4 episodes leftContinue S2 E3(Trailer)?$/, view);
    assert.equal(text.querySelector('.rating'), null);
    assert.ok(text.classList.contains('has-no-line'));
    const t = title('sintel');
    const { synopsis } = t;
    t.synopsis = '';
    const bare = await start({ url: `http://127.0.0.1/?view=${view}&profile=robin#/title/sintel` });
    assert.equal(bare.screen.querySelector('.synopsis'), null, 'the title page too');
    const { glance } = await import('../site/js/info.js');
    assert.deepEqual(glance(t), []);
    t.synopsis = synopsis;
  }
});

const goneBy = (page) => page.screen.querySelector('iframe') === null;

test('TV: a trailer starts after three seconds of rest, not before, and without sound', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/home', async (page, wait) => {
  page.press('ArrowDown');
  wait(260);
  await settle();
  wait(2739);
  assert.ok(goneBy(page));
  wait(1);
  assert.match(page.screen.querySelector('iframe').getAttribute('src'), /[?&]mute=1/);
}));

test('desktop and phone: hovering, resting and opening a page never start a trailer, the button does', (t) => timed(t, 'http://127.0.0.1/?view=desktop&profile=alex#/home', async (page, wait) => {
  page.screen.querySelectorAll('.card')[5].fire('mouseenter');
  wait(140);
  wait(260);
  await settle();
  wait(60000);
  assert.ok(goneBy(page));
  const button = () => page.screen.querySelector('.btn-trailer');
  button().click();
  assert.match(page.screen.querySelector('iframe').getAttribute('src'), /[?&]mute=1/);
  assert.equal(button().textContent, 'Stop trailer');
  button().click();
  assert.equal(button().textContent, 'Trailer');
  wait(60000);
  assert.ok(goneBy(page), 'it stays off');
  button().click();
  wait(9000);
  assert.equal(button().textContent, 'Trailer can’t play');

  const phone = await start({ url: 'http://127.0.0.1/?view=phone&profile=alex#/title/sintel' });
  wait(60000);
  assert.ok(goneBy(phone));
  phone.screen.querySelector('.btn-trailer').click();
  assert.ok(!goneBy(phone));
  const none = await start({ url: 'http://127.0.0.1/?view=phone&profile=alex#/title/orbital-horizon' });
  assert.equal(none.screen.querySelector('.btn-trailer'), null, 'no button without a trailer');
}));

const labels = (page, selector) => page.screen.querySelectorAll(selector).map((n) => n.textContent);
const pick = (page, text, within = '.ask') => page.screen.querySelector(within).querySelectorAll('button').find((b) => b.textContent === text).click();
const reload = async (page, url) => {
  const [path, hash = ''] = url.split('#');
  const withDemo = /[?&]demo=/.test(path) ? path : `${path}${path.includes('?') ? '&' : '?'}demo=1&trailers=on`;
  const next = install({ url: `${withDemo}${hash ? `#${hash}` : ''}` });
  for (const [key, value] of page.stored) next.stored.set(key, value);
  await import(`../site/js/main.js?run=${run++}`);
  return next;
};
const plainOptions = () => { store.settings = null; };

test('trailers can be off for one person, and that is remembered', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex#/settings', async (page, wait) => {
  page.press('ArrowDown', 'ArrowDown');
  assert.equal(focused(page).textContent, 'Trailers play by themselves on the TVOn');
  page.press('Enter');
  assert.equal(focused(page).textContent, 'On');
  page.press('ArrowDown', 'Enter');
  assert.equal(focused(page).textContent, 'Trailers play by themselves on the TVOff', 'the focus is back on the line');
  assert.deepEqual(Object.entries(JSON.parse(page.stored.get('couch-preview-settings'))).map(([id, o]) => [id, o.trailers]), [['alex', false], ['sam', true], ['robin', true]]);
  for (const [id, plays] of [['alex', false], ['sam', true]]) {
    const next = await reload(page, `http://127.0.0.1/?view=tv&find=0&profile=${id}#/title/sintel`);
    await settle();
    wait(3000);
    assert.equal(!goneBy(next), plays, id);
  }
  plainOptions();
}));

test('odd settings in storage are ignored, and the older kind is still read', async () => {
  const lines = async (kept) => {
    const page = install({ url: 'http://127.0.0.1/?demo=1&trailers=on&view=tv&profile=alex#/settings' });
    page.stored.set('couch-preview-settings', kept);
    await import(`../site/js/main.js?run=${run++}`);
    return labels(page, '.setting-value').slice(0, -1); // the last line is about the version, not about the person
  };
  const first = ['English', 'On', 'After 3 episodes', 'Original language', 'English'];
  for (const odd of ['{', 'null', '7', '{"alex":"no"}', '{"alex":null}', '{"alex":{"language":"xx","trailers":1,"askAfter":11,"audio":"constructor","subtitles":[7,"xx"],"picks":7}}', '{"alex":{"language":"stretched","askAfter":"3"}}']) {
    assert.deepEqual(await lines(odd), first, odd);
  }
  assert.deepEqual(await lines('{"alex":false}'), ['English', 'Off', ...first.slice(2)]);
  assert.deepEqual(await lines('{"alex":{"language":"nl","trailers":true,"askAfter":0,"audio":"ja","subtitles":"nl"}}'), ['Nederlands', 'Aan', 'Nooit', 'Japans', 'Nederlands']);
  plainOptions();
});

test('Who is watching shows only people; the avatar opens the page of whoever is watching', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=sam#/title/sintel` });
    page.screen.querySelectorAll('button').find((b) => b.textContent === 'Sam').click();
    assert.equal(page.screen.querySelector('.me').querySelector('h1').textContent, 'Sam');
    assert.ok(!page.screen.querySelector('.me').textContent.match(/Alex|Robin/));
    assert.equal(page.screen.querySelectorAll('.setting').length, 6);
    assert.ok(labels(page, view === 'phone' ? '.tab' : '.rail-item').includes('Sam'), 'avatar stays in place in the fixed menu');
    assert.ok(labels(page, view === 'phone' ? '.tab' : '.rail-item').includes('Home'));
    assert.ok(page.screen.querySelector(view === 'phone' ? '.tab-me' : '.rail-me').classList.contains('is-current'), 'current section is lit up');
    page.press('Escape');
    assert.equal(page.screen.querySelector('.me'), null);
    assert.match(page.screen.querySelector(view === 'phone' ? '.title-text' : '.stage-text').textContent, /Save/, 'back where they were');

    page.screen.querySelectorAll('button').find((b) => b.textContent === 'Sam').click();
    page.screen.querySelectorAll('.btn').find((b) => b.textContent === 'About').click();
    page.press('Escape');
    assert.ok(page.screen.querySelector('.me'));
    pick(page, 'Switch person', '.me');
    assert.deepEqual(labels(page, 'button'), ['Continue as Sam', 'Alex', 'Robin']);
    page.screen.querySelector('.person').click();
    assert.equal(page.screen.querySelector('.me'), null, 'their page does not come back');
    assert.match(page.screen.textContent, /Save/);
  }
});

test('the page of a person does not lose the place they left', async () => {
  const page = await start(home('alex'));
  page.press('ArrowDown', 'ArrowRight', 'ArrowRight');
  const place = [heading(page), focused(page).getAttribute('aria-label')];
  page.press('ArrowLeft', 'ArrowLeft', 'ArrowLeft', 'ArrowUp', 'Enter'); // the face is right above Home
  assert.ok(page.screen.querySelector('.me'));
  assert.equal(focused(page).textContent, 'Switch person');
  page.press('Escape');
  assert.equal(heading(page), place[0]);
});

test('the menu stands still on every page, current page is lit up, and Home on Home goes to the top', async () => {
  const menu = (page) => page.screen.querySelectorAll('.rail-item').map((b) => b.textContent);
  const all = ['Alex', 'Home', 'Search', 'Pick for me', 'My list', 'Live TV', 'History'];
  for (const view of ['tv', 'desktop']) {
    const startPage = await start(home('alex', view));
    assert.deepEqual(menu(startPage), all);
    assert.equal(startPage.screen.querySelector('.rail-item.is-current').textContent, 'Home');
    for (const [route, label] of [['search', 'Search'], ['pick', 'Pick for me'], ['saved', 'My list'], ['live', 'Live TV'], ['history', 'History']]) {
      const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/${route}` });
      assert.deepEqual(menu(page), all, route);
      assert.equal(page.screen.querySelector('.rail-item.is-current').textContent, label, route);
    }
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/title/sintel` });
    assert.deepEqual(menu(page), all, 'same fixed menu on title page');
    const own = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/settings` });
    assert.deepEqual(menu(own), all);
    assert.equal(own.screen.querySelector('.rail-item.is-current').textContent, 'Alex');
  }
  const phone = await start({ url: 'http://127.0.0.1/?view=phone&profile=alex#/saved' });
  const tabs = () => phone.screen.querySelectorAll('.tab').map((b) => b.textContent);
  assert.deepEqual(tabs(), ['Home', 'Search', 'My list', 'Live TV', 'Alex']);
  assert.equal(phone.screen.querySelector('.tab.is-current').textContent, 'My list');
  phone.screen.querySelectorAll('.tab')[0].click();
  assert.deepEqual(tabs(), ['Home', 'Search', 'My list', 'Live TV', 'Alex']);
  assert.equal(phone.screen.querySelector('.tab.is-current').textContent, 'Home');
});

test('the loading screen: every animal, a new wish each time, puzzled when nothing is found', async () => {
  const { WISHES } = await import('../site/data/wishes.js');
  store.wishes = 0;
  const seen = [];
  for (const p of PROFILES) {
    const page = await start({ url: `http://127.0.0.1/?view=tv&profile=${p.id}&find=20#/title/sintel` });
    page.press('Enter');
    assert.equal(loading(page).querySelector('.animal').dataset.animal, p.animal, p.id);
    assert.equal(loading(page).querySelector('.loading-note').textContent, 'We’re finding it for you. This can take a minute.');
    seen.push(loading(page).querySelector('.loading-wish').textContent);
  }
  assert.equal(seen[0], 'Enjoy the movie, Alex');
  assert.equal(new Set(seen).size, PROFILES.length);
  assert.ok(PROFILES.every((p, i) => seen[i].includes(p.name)) && !/[{}]/.test(seen.join()));
  assert.equal(WISHES.length, 5);
  store.wishes = 0;
  const episode = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex&find=20#/title/orbital-horizon' });
  episode.press('Enter');
  assert.match(words(episode), /^Enjoy the episode, Alex/);
  const none = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex&find=0&nothing=1#/title/sintel' });
  none.press('Enter');
  assert.ok(loading(none).classList.contains('is-none'));
});

test('a trailer stops when the loading screen comes', (t) => timed(t, 'http://127.0.0.1/?view=desktop&profile=alex&find=20#/title/sintel', async (page, wait) => {
  page.screen.querySelector('.btn-trailer').click();
  page.screen.querySelector('.btn-main').click();
  assert.ok(loading(page));
  wait(450);
  assert.ok(goneBy(page));
}));

test('the player is there the moment a version is, and the loading screen fades off it', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex&find=20#/play/orbital-horizon/2/3', async (page, wait) => {
  page.press('ArrowDown', 'ArrowRight', 'Enter');
  assert.ok(loading(page));
  wait(20000);
  assert.equal(loading(page), null);
  assert.equal(page.screen.querySelectorAll('.loading').length, 1);
  page.press('ArrowDown', 'Enter');
  assert.equal(page.screen.querySelector('.player-toggle').getAttribute('aria-label'), 'Play', 'keys reach the player already');
  wait(450);
  assert.equal(page.screen.querySelectorAll('.loading').length, 0);
}));

test('cards take the best picture there is, and the upright one only when there is no wide one', async () => {
  const { artOf } = await import('../site/js/art.js');
  await start(home('alex'));
  const t = { card: 'titled.jpg', clean: 'clean.jpg', hero: 'hero.jpg', logo: 'logo.png', poster: 'poster.jpg' };
  const way = (change) => { const { way: w, card, large } = artOf({ ...t, ...change }); return [w, card, large]; };
  assert.deepEqual(way({}), ['titled', 'titled.jpg', 'hero.jpg']);
  assert.deepEqual(way({ card: null }), ['logo', 'clean.jpg', 'hero.jpg']);
  assert.deepEqual(way({ card: null, logo: null }), ['text', 'clean.jpg', 'hero.jpg']);
  assert.deepEqual(way({ card: null, clean: null, hero: null }), ['poster', 'poster.jpg', 'poster.jpg']);
  assert.deepEqual(way({ clean: null, hero: null }), ['titled', 'titled.jpg', 'titled.jpg']);
  const bare = way({ card: null, clean: null, hero: null, poster: null, logo: null });
  assert.deepEqual([bare[0], bare[1] ?? null, bare[2] ?? null], ['text', null, null]);

  const { card } = await import('../site/js/dom.js');
  const base = { ...title('sintel'), id: 'x', card: null };
  const text = card({ ...base, logo: null });
  assert.equal(text.textContent, base.name);
  const poster = card({ ...base, clean: null, hero: null });
  assert.ok(!poster.classList.contains('is-tall'), 'every card is the same wide size');
  assert.ok(poster.querySelector('.is-poster') && poster.querySelector('.composed') && poster.querySelector('.logo-text'));
  assert.equal(poster.textContent, base.name);
  const empty = card({ ...base, logo: null, clean: null, hero: null, poster: null });
  assert.equal(empty.textContent, base.name);
  assert.ok(!('src' in empty.querySelector('.art').dataset));
});

test('the preview bar can pretend that pictures are missing: all four kinds, and focus keeps its place', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=robin&art=mixed#/home' });
  const cards = () => page.screen.querySelectorAll('.card');
  const count = () => [
    cards().filter((c) => c.querySelector('.is-poster') && c.querySelector('.logo-text')).length,
    cards().filter((c) => c.querySelector('.composed') && c.querySelector('.logo')).length,
    cards().filter((c) => c.querySelector('.composed') && !c.querySelector('.is-poster') && c.querySelector('.logo-text')).length,
  ];
  assert.ok(count().every((n) => n >= 3), String(count()));
  page.press('ArrowDown', 'ArrowDown', 'ArrowRight', 'ArrowRight');
  const place = focused(page).getAttribute('aria-label');
  const b = document.createElement('button');
  b.dataset.art = 'real';
  document.querySelector('#deck').append(b);
  document.querySelector('#deck').fire('click', { target: b });
  const expectedLogo = cards().filter((c) => !title(c.dataset.id).card).length;
  assert.deepEqual(count(), [0, expectedLogo, 0]);
  assert.equal(focused(page).getAttribute('aria-label'), place);
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const route of ['home', 'saved', 'pick', 'search', 'title/singularity', 'title/coffee-run']) {
      const other = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex&art=mixed#/${route}` });
      assert.ok(!/undefined|null/.test(other.screen.textContent));
      for (const img of other.screen.querySelectorAll('img')) {
        assert.ok(img.src || img.dataset.src || img.classList.contains('stage-art'), `${view} ${route}`);
        assert.ok(!/undefined|null/.test(`${img.src ?? ''} ${img.dataset.src ?? ''}`), `${view} ${route}`);
      }
    }
  }
  store.mixed = false;
});

test('holding OK half a second on Continue watching opens our menu, Back closes, and a short press still plays', (t) => timed(t, home('alex').url, async (page, wait) => {
  const names = () => page.screen.querySelectorAll('.row')[0].querySelectorAll('.card').map((c) => c.getAttribute('aria-label').split(',')[0]);
  const before = [...store.person('alex').progress];
  page.press('ArrowRight');
  const [first, second, third] = names();
  page.down('Enter');
  assert.ok(focused(page).classList.contains('is-pressed'), 'the press shows at once');
  page.down('Enter', { repeat: true });
  wait(500);
  page.up('Enter');
  assert.ok(!playing(page));
  assert.deepEqual(page.screen.querySelector('.ask-buttons').querySelectorAll('button').map((b) => b.textContent), ['Resume', 'Watched', 'Save', 'Remove from this row', 'Not for me']);
  assert.equal(focused(page).textContent, 'Resume');
  page.press('Escape');
  assert.equal(page.screen.querySelector('.ask'), null);
  assert.deepEqual(names().slice(0, 2), [first, second]);
  page.down('Enter');
  wait(500);
  page.up('Enter');
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter'); // Remove from this row
  assert.deepEqual(names().slice(0, 2), [first, third]);
  assert.equal(heading(page), 'Continue watching');
  assert.equal(focused(page).getAttribute('aria-label').split(',')[0], third);
  page.down('Enter');
  wait(499);
  page.up('Enter');
  assert.ok(playing(page));
  store.person('alex').progress = new Map(before);
}));

test('OK on buttons without a hold menu works the moment it goes down', async () => {
  const page = await start(home('alex'));
  page.press('ArrowUp'); // main Play button
  page.down('Enter');
  assert.ok(playing(page));
});

test('the title page can remove a title too, and the row goes when it is empty', async () => {
  const sam = store.person('sam');
  const before = [...sam.progress];
  for (const view of ['tv', 'phone']) {
    for (const [id] of before) {
      const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=sam#/title/${id}` });
      const find = () => page.screen.querySelectorAll('.btn').find((b) => b.textContent === 'Remove from Continue Watching');
      find().click();
      assert.equal(find(), undefined);
      assert.match(page.screen.querySelector('.btn-main').textContent, /^Play/);
      assert.equal(sam.progress.has(id), false);
    }
    const page = await start(home('sam', view));
    assert.ok(!page.screen.textContent.includes('Continue watching'), view);
    sam.progress = new Map(before);
    const again = await start(home('sam', view));
    assert.equal(again.screen.querySelector(view === 'phone' ? '.hero-name' : 'h2').textContent, 'Continue watching');
  }
});

test('desktop: every card has its own menu via three dots or right-click, and the title page has no Remove', async () => {
  const sam = store.person('sam');
  const before = [...sam.progress];
  const page = await start(home('sam', 'desktop'));
  const contBoxes = () => page.screen.querySelector('.row').querySelectorAll('.card-box');
  assert.equal(contBoxes().length, before.length);
  assert.equal(page.screen.querySelectorAll('.card-dots').length, page.screen.querySelectorAll('.card').length);
  const [card, dots] = contBoxes()[1].children;
  assert.equal(dots.getAttribute('aria-label'), 'Options for Wing It!');
  card.focus();
  page.press('ArrowRight');
  assert.match(document.activeElement.getAttribute('aria-label'), /^Fathom Line/, 'the arrows go from card to card');
  dots.click();
  assert.deepEqual(page.screen.querySelector('.ask-buttons').querySelectorAll('button').map((b) => b.textContent), ['Resume', 'Watched', 'Save', 'Remove from this row', 'Not for me']);
  page.press('Escape');
  assert.equal(page.screen.querySelector('.ask'), null);
  assert.equal(contBoxes().length, before.length);
  card.fire('contextmenu', { clientX: 200, clientY: 300 });
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter');
  assert.equal(sam.progress.has('wing-it'), false);
  assert.equal(contBoxes().length, before.length - 1);
  const titlePage = await start({ url: 'http://127.0.0.1/?view=desktop&profile=sam#/title/iron-meridian' });
  assert.match(titlePage.screen.querySelector('.stage-text').textContent, /Continue S3 E1/);
  assert.ok(!titlePage.screen.textContent.includes('Remove from'));
  sam.progress = new Map(before);
});

test('Pick for me on the TV: one title, right shows another, left the one before, OK plays, Back leaves', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/pick' });
  const name = () => page.screen.querySelector('.logo').getAttribute('alt');
  const first = name();
  assert.equal(page.screen.querySelectorAll('.card').length, 0);
  assert.match(focused(page).textContent, /^Play/);
  const seen = new Set([first]);
  for (let i = 0; i < 9; i++) { page.press('ArrowRight'); seen.add(name()); }
  assert.equal(seen.size, 10);
  for (let i = 0; i < 9; i++) page.press('ArrowLeft');
  assert.equal(name(), first);
  page.press('ArrowRight');
  const second = name();
  page.press('Enter');
  assert.ok(playing(page));
  page.press('Escape');
  assert.equal(name(), second, 'the same title is still there');
  page.press('Escape');
  assert.ok(!page.screen.querySelector('.tv').classList.contains('is-pick'));
  assert.ok(page.screen.querySelectorAll('.card').length > 10);
});

test('Pick for me on desktop and phone', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=desktop&profile=sam#/pick' });
  const name = () => page.screen.querySelector('.logo').getAttribute('alt');
  const first = name();
  page.press('ArrowRight');
  assert.notEqual(name(), first);
  page.press('ArrowLeft');
  assert.equal(name(), first);
  const phone = await start({ url: 'http://127.0.0.1/?view=phone&profile=robin#/pick' });
  const before = phone.screen.querySelector('.logo').getAttribute('alt');
  phone.screen.querySelectorAll('.btn').find((b) => b.textContent === 'Another one').click();
  assert.notEqual(phone.screen.querySelector('.logo').getAttribute('alt'), before);
});

test('an empty Saved still has somewhere to go', async () => {
  const { saved } = store.person('robin');
  const kept = saved.splice(0);
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=robin#/saved` });
    assert.match(page.screen.textContent, /Nothing here yet/);
    if (view === 'tv') { page.press('ArrowRight', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Enter'); assert.ok(page.screen.querySelector('.is-pick')); }
  }
  saved.push(...kept);
});

test('search waits for two letters in every view', async () => {
  const tv = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/search' });
  const tvInput = tv.screen.querySelector('.tv-field-input');
  tvInput.value = 'c';
  tvInput.fire('input');
  assert.equal(tv.screen.querySelectorAll('.search-word').length, 6);
  tvInput.value = 'ch';
  tvInput.fire('input');
  assert.equal(tv.screen.querySelectorAll('.search-word').length, 0);
  assert.match(tv.screen.textContent, /Results for “ch”/);
  for (const view of ['desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/search` });
    const menu = page.screen.querySelector('.search-menu');
    const input = page.screen.querySelector('.search-input');
    const type = (text) => { input.value = text; input.fire('input'); };
    type('c');
    assert.ok(menu.querySelectorAll('.genre').length >= 6 && !menu.classList.contains('is-deep'));
    type('ch');
    assert.equal(menu.querySelectorAll('.genre').length, 0);
    type('c');
    page.press('Escape');
    assert.equal(input.value, '', 'Back clears one letter first');
    assert.ok(page.screen.querySelector('.search-menu'));
  }
});

test('desktop player keys: space, arrows for time and volume, F, M and C', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=desktop&profile=robin#/play/charge' });
  document.activeElement = document.body;
  const player = page.screen.querySelector('.player');
  const said = () => player.querySelector('.player-say').textContent;
  const time = () => player.querySelector('.player-time').textContent;
  const toggle = () => player.querySelector('.player-toggle').getAttribute('aria-label');
  page.press(' ');
  assert.equal(toggle(), 'Play');
  page.press(' ');
  assert.equal(toggle(), 'Pause');
  page.press('ArrowRight', 'ArrowRight', 'ArrowLeft');
  assert.equal(time(), '0:10');
  page.press('ArrowDown', 'ArrowDown');
  assert.equal(said(), 'Volume 90%');
  page.press('ArrowUp', 'ArrowUp', 'ArrowUp');
  assert.equal(said(), 'Volume 100%');
  page.press('m');
  assert.equal(said(), 'Muted');
  page.press('M');
  assert.equal(said(), 'Volume 100%');
  page.press('c');
  assert.equal(said(), 'Subtitles off');
  assert.equal(player.querySelector('.player-words').hidden, true);
  page.press('c');
  assert.equal(said(), 'Subtitles on');
  let asked = 0;
  page.screen.requestFullscreen = async () => { asked++; };
  page.press('f');
  assert.equal(asked, 1);
  player.querySelector('.player-range').focus();
  page.press('ArrowRight');
  assert.equal(time(), '0:20', 'also after dragging the time line');
  const tv = await start({ url: 'http://127.0.0.1/?view=tv&profile=robin#/play/charge' });
  assert.equal(tv.screen.querySelector('.player-tool'), null);
});

test('TV title page: Remove is the last item of the page and not among the buttons', async () => {
  const before = [...store.person('alex').progress];
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/title/orbital-horizon' });
  assert.deepEqual(page.screen.querySelector('.stage-actions').querySelectorAll('.btn').map((b) => b.textContent.slice(0, 4)), ['Cont', 'Save', 'Not ', 'Watc']);
  for (let i = 0; i < 9; i++) page.press('ArrowDown');
  assert.equal(focused(page).textContent, 'Remove from Continue Watching');
  assert.ok(focused(page).classList.contains('btn-text'));
  page.press('Enter');
  assert.match(focused(page).textContent, /^Play S1 E1/);
  for (let i = 0; i < 9; i++) page.press('ArrowDown');
  assert.equal(heading(page), 'More like this');
  store.person('alex').progress = new Map(before);
});

test('the faces are drawn from the profile pictures, without a mouth, a body or a shade', async () => {
  const { readFileSync, readdirSync } = await import('node:fs');
  const { makeFaces, PARTS } = await import('../scripts/faces.mjs');
  assert.equal(readFileSync(new URL('../site/js/faces.js', import.meta.url), 'utf8'), makeFaces(), 'run: node scripts/faces.mjs');
  await start(home('alex'));
  const { ANIMALS, HABITS, MOVES, animal } = await import('../site/js/face.js');
  const names = readdirSync(new URL('../site/assets/avatars/', import.meta.url)).filter((f) => f.endsWith('.svg')).map((f) => f.replace('.svg', '')).sort();
  assert.equal(names.length, 23, 'all 23 faces are present');
  assert.deepEqual(names, ANIMALS);
  assert.deepEqual(names.filter((n) => HABITS[n] === HABITS.crow), ['crow'], 'nobody else looks at you like the crow');
  assert.deepEqual(PROFILES.map((p) => p.animal), ['fox', 'owl', 'cat']);
  for (const name of names) {
    assert.ok(HABITS[name] && MOVES[HABITS[name]], `${name} has a valid habit from MOVES`);
    const picture = readFileSync(new URL(`../site/assets/avatars/${name}.svg`, import.meta.url), 'utf8');
    // Every face has bg, head + all 5 groups with numeric pivots, and NO style, script, link, href, or event handlers.
    assert.doesNotMatch(picture, /<(style|script|a|link|image|use|foreignObject)\b|xlink:|href=|\bon[a-z]+=/i, `${name} must have no style, script or link`);
    assert.match(picture, /<circle class="bg"[^>]*fill="#[0-9a-f]{6}"/i, `${name} has bg circle`);
    assert.match(picture, /<g class="head"[^>]*data-pivot="[\d.]+,[\d.]+"/, `${name} has head pivot`);
    for (const part of PARTS) {
      assert.match(picture, new RegExp(`<g class="${part}"[^>]*data-pivot="[\\d.]+,[\\d.]+"`), `${name} has ${part} pivot`);
    }
    const node = animal(name);
    const drawn = ['path', 'circle'].flatMap((tag) => node.querySelectorAll(tag));
    const shapes = [...picture.matchAll(/<(?:path|circle)(?! class="bg")[^>]*>/g)].map(([tag]) => tag);
    assert.equal(drawn.length, shapes.length, name);
    for (const n of drawn) {
      const marks = n.tagName === 'PATH' ? [`d="${n.getAttribute('d')}"`, `fill="${n.getAttribute('fill')}"`] : ['cx', 'cy', 'r', 'fill'].map((k) => `${k}="${n.getAttribute(k)}"`);
      assert.ok(shapes.some((tag) => marks.every((m) => tag.includes(m))), `${name}: ${marks}`);
    }
    const groups = node.querySelectorAll('g').map((g) => g.className).filter(Boolean);
    assert.equal(groups.length, 8, `${name} groups`);
    assert.deepEqual(groups.slice(0, 2), ['animal-lean', 'animal-head']);
    assert.deepEqual(groups.slice(-3), ['animal-look', 'animal-eye-left', 'animal-eye-right']);
    assert.deepEqual([...groups.slice(2, 5)].sort(), ['animal-ear-left', 'animal-ear-right', 'animal-face']);
    // Joints in the measures of the picture: old browsers have no transform-box.
    for (const part of ['lean', 'head', 'ear-left', 'ear-right', 'eye-left', 'eye-right']) assert.match(node.querySelector(`.animal-${part}`).style.transformOrigin, /^[\d.]+px [\d.]+px$/, `${name} ${part}`);
  }
});

test('the head tilts when the search takes long, and when nothing is found', (t) => timed(t, 'http://127.0.0.1/?view=tv&profile=alex&find=20&nothing=1#/title/sintel', async (page, wait) => {
  page.press('Enter');
  const has = (name) => loading(page).classList.contains(name);
  wait(7999);
  assert.ok(!has('is-long'));
  wait(1);
  assert.ok(has('is-long') && !has('is-none'));
  wait(12000);
  assert.ok(has('is-none'));
  page.press('Enter');
  assert.ok(!has('is-none') && !has('is-long'), 'trying again starts fresh');
}));

const upNext = (page) => page.screen.querySelector('.next');
const inNext = (page) => upNext(page).querySelector('.is-focus').textContent;
const top = (page) => page.screen.querySelector('.player-top').textContent;
// Time in the player goes by the second, with a clock that the test moves.
const watching = async (t, url, body) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const before = [...store.person('alex').progress];
  await body(await start({ url }), (ms) => t.mock.timers.tick(ms));
  store.person('alex').progress = new Map(before);
  store.settings = null;
  store.unattended = 0;
};
const deckPress = (name, value) => {
  const b = document.createElement('button');
  if (name === 'id') b.setAttribute('id', value); else b.dataset[name] = value;
  document.querySelector('#deck').append(b);
  document.querySelector('#deck').fire('click', { target: b });
};

test('the next episode: a card when the credits start, ten seconds, then it plays', (t) => watching(t, 'http://127.0.0.1/?view=tv&profile=alex#/play/orbital-horizon/2/3', async (page, wait) => {
  assert.equal(upNext(page), null);
  deckPress('ending', 'next');
  assert.match(upNext(page).textContent, /^Next episode in 10 secondsS2 E4 .+Play nowStop$/);
  assert.ok(upNext(page).querySelector('img').getAttribute('src'));
  assert.equal(inNext(page), 'Play now');
  wait(9000);
  assert.match(upNext(page).textContent, /^Next episode in 1 secondS2/);
  assert.match(top(page), /S2 E3/);
  wait(1000);
  assert.match(top(page), /S2 E4/);
  assert.equal(upNext(page), null);
  assert.deepEqual(store.progress('orbital-horizon'), { s: 2, e: 4, at: 0 }, 'Continue watching has moved on');
}));

test('the next episode: play now, stop and Back, in every view', async (t) => {
  for (const view of ['tv', 'desktop', 'phone']) {
    await t.test(view, (sub) => watching(sub, `http://127.0.0.1/?view=${view}&profile=alex&ending=1#/play/orbital-horizon/2/3`, async (page, wait) => {
      upNext(page).querySelectorAll('button')[0].click();
      assert.match(top(page), /S2 E4/, 'now');
      deckPress('ending', 'next');
      upNext(page).querySelectorAll('button')[1].click();
      assert.equal(upNext(page), null, 'stop');
      wait(30000);
      assert.match(top(page), /S2 E4/);
      assert.equal(upNext(page), null, 'and it does not ask again');
      const again = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex&ending=1#/play/orbital-horizon/2/3` });
      again.press('Escape');
      assert.equal(upNext(again), null);
      assert.ok(playing(again), 'the credits go on');
      wait(30000);
      assert.match(top(again), /S2 E3/);
    }));
  }
});

test('the next episode: with a remote', (t) => watching(t, 'http://127.0.0.1/?view=tv&profile=alex&ending=1#/play/orbital-horizon/2/3', async (page, wait) => {
  page.press('ArrowRight');
  assert.equal(inNext(page), 'Play now', 'a key that was meant for the player');
  wait(500);
  page.press('ArrowRight');
  assert.equal(inNext(page), 'Stop');
  page.press('ArrowLeft', 'ArrowDown', 'Enter');
  assert.match(top(page), /S2 E4/);
}));

test('without known credits the card comes at the very end, and after the last episode or a movie there is none', (t) => watching(t, 'http://127.0.0.1/?view=tv&profile=alex#/play/epoque-of-light/1/4', async (page, wait) => {
  page.press('ArrowRight');
  deckPress('ending', 'next');
  const times = page.screen.querySelectorAll('.player-time').map((n) => n.textContent);
  assert.equal(times[0], times[1]);
  assert.match(upNext(page).textContent, /S2 E1/, 'over to the next season');
  page.press('Escape');
  assert.ok(!playing(page), 'nothing is left to watch');
  for (const route of ['play/epoque-of-light/2/4', 'play/charge']) {
    const last = await start({ url: `http://127.0.0.1/?view=tv&profile=alex#/${route}` });
    deckPress('ending', 'next');
    wait(20000);
    assert.equal(upNext(last), null, route);
    assert.ok(playing(last));
    last.press('Escape');
    assert.equal(store.progress(route.split('/')[1]), undefined, 'seen to the end');
  }
}));

// The episodes run to their end by themselves here, because that is what is being counted.
test('still watching: asked after three episodes in a row without a button, and never when that is set', (t) => watching(t, 'http://127.0.0.1/?view=tv&profile=alex#/play/orbital-horizon/1/1', async (page, wait) => {
  const minutes = (n) => { for (let i = 0; i < n * 60; i++) wait(1000); };
  const until = (episode) => { for (let i = 0; i < 90 && !top(page).includes(episode) && !upNext(page)?.textContent.includes('Still'); i++) minutes(1); };
  until('S1 E2');
  until('S1 E3');
  until('S1 E4');
  assert.match(top(page), /S1 E4/);
  assert.equal(upNext(page), null);
  until('S1 E5');
  assert.match(top(page), /S1 E4/);
  assert.match(upNext(page).textContent, /^Still watching\?S1 E5 .+ContinueStop$/);
  const time = page.screen.querySelector('.player-time').textContent;
  minutes(60);
  assert.equal(page.screen.querySelector('.player-time').textContent, time, 'it waits');
  assert.equal(inNext(page), 'Continue');
  page.press('Enter');
  assert.match(top(page), /S1 E5/);
  until('S1 E6');
  page.press('ArrowRight');
  assert.equal(store.unattended, 0, 'any button starts the count again');
  store.me.options.askAfter = 0;
  store.unattended = 50;
  until('S1 E7');
  assert.match(top(page), /S1 E7/);
  store.me.options.askAfter = 1;
  store.unattended = 0;
  until('S1 E8');
  until('S1 E9');
  assert.match(upNext(page).textContent, /^Still watching/);
  page.press('Escape');
  assert.ok(!playing(page), 'nobody is there, so Back leaves');
}));

test('connecting: the TV field, a wrong code, the right one, and who is watching', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&connect=1' });
  assert.equal(page.screen.querySelectorAll('.key').length, 0, 'no on-screen code pad');
  assert.equal(labels(page, '.connect-box').length, 8);
  const box = page.screen.querySelector('.connect-boxes');
  const input = box.querySelector('.tv-field-input');
  assert.ok(input, 'real input inside the boxes');
  assert.equal(input.getAttribute('autocapitalize'), 'characters');
  assert.equal(input.getAttribute('autocomplete'), 'off');
  assert.equal(input.getAttribute('spellcheck'), 'false');
  assert.equal(box.classList.contains('is-open'), true, 'keyboard opens by itself when screen arrives');
  const code = () => labels(page, '.connect-box').join('');
  input.value = 'qw 0s-1o';
  input.fire('input');
  assert.equal(code(), 'QWS', 'any case, without spaces/dashes and invalid letters left out');
  assert.equal(input.value, 'QWS');
  input.value = 'QW';
  input.fire('input');
  assert.equal(code(), 'QW');
  input.value = 'QW0o cdefgh';
  input.fire('input');
  await settle();
  assert.equal(code(), '', 'wrong code empties the boxes right away');
  assert.equal(input.value, '');
  assert.equal(box.classList.contains('is-open'), true, 'keyboard stays open after wrong code');
  assert.equal(page.screen.querySelector('.connect-note').textContent, 'That code isn’t right. Check it and try again.', 'message stays until the next letter');
  input.value = 'k7rm 4w-q9';
  input.fire('input');
  await settle();
  assert.equal(box.classList.contains('is-open'), false, 'right code closes the keyboard');
  assert.deepEqual(labels(page, 'button'), ['Alex', 'Sam', 'Robin'], 'nobody was here before');
  const later = await reload(page, 'http://127.0.0.1/?view=tv');
  assert.equal(later.screen.querySelector('.connect'), null);
});

test('connecting: one field on desktop and phone connects automatically after 8 chars and clears on wrong code', async () => {
  for (const view of ['desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&connect=1#/home` });
    const input = page.screen.querySelector('.connect-input');
    assert.equal(page.screen.querySelector('.connect').querySelector('button'), null, `${view}: no Connect button`);
    const send = async (text, submit = false) => {
      input.value = text;
      input.fire('input');
      if (submit) page.screen.querySelector('.connect').fire('submit');
      await settle();
    };
    for (const wrong of ['', 'abc']) {
      await send(wrong, true);
      assert.equal(input.value, '', 'wrong code clears the field');
      assert.equal(document.activeElement, input, 'cursor stays in the field');
      assert.match(page.screen.querySelector('.connect-note').textContent, /^That code isn’t right/);
    }
    for (const wrong of ['k7rm 4wq8', '<img src=x>', 'K7RM4WQ9K7RM4WQ9', 'constructor']) {
      await send(wrong);
      assert.equal(input.value, '', 'wrong 8+ char code auto-checks and clears');
      assert.equal(document.activeElement, input, 'cursor stays in the field');
      assert.match(page.screen.querySelector('.connect-note').textContent, /^That code isn’t right/);
    }
    await send(' t3xh 8d-pn\n');
    assert.equal(page.screen.querySelector('.connect'), null);
    assert.equal(page.screen.querySelector('.opening'), null, 'one person: straight to the main page');
    assert.ok(page.screen.querySelectorAll('.card').length > 10);
    page.press('Escape');
    assert.equal(page.screen.querySelector('.opening'), null, 'nobody to choose');
    page.screen.querySelectorAll('button').find((b) => b.textContent === 'Sam').click();
    assert.ok(page.screen.querySelector('.me'));
    assert.ok(!page.screen.textContent.includes('Switch person'));
    const later = await reload(page, `http://127.0.0.1/?view=${view}`);
    assert.ok(!later.screen.querySelector('.connect') && !later.screen.querySelector('.opening'));
  }
  store.household = 'family';
});

test('connecting: the preview bar, and an odd household in storage', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/home' });
  deckPress('id', 'disconnect');
  assert.ok(page.screen.querySelector('.connect'));
  deckPress('code', 'T3XH8DPN');
  await settle();
  assert.match(focused(page).getAttribute('aria-label'), /^Iron Meridian/);
  const odd = install({ url: 'http://127.0.0.1/?demo=1&view=tv' });
  odd.stored.set('couch-preview-household', '__proto__');
  await import(`../site/js/main.js?run=${run++}`);
  assert.equal(odd.screen.querySelectorAll('.person').length, PROFILES.length);
});

// The sample household with more people in it, for as long as the test takes.
async function withPeople(names, work) {
  const { HOUSEHOLDS } = await import('../site/data/households.js');
  const extra = names.map((name, i) => ({ ...PROFILES[2], id: `extra-${i}`, name }));
  const { people } = HOUSEHOLDS[0];
  const [had, hadPeople] = [PROFILES.length, people.length];
  PROFILES.push(...extra);
  people.push(...extra.map((p) => p.id));
  enableDemo({ forceReload: true });
  try { await work(); } finally {
    PROFILES.length = had;
    people.length = hadPeople;
    enableDemo({ forceReload: true });
  }
}
const faces = (page) => page.screen.querySelectorAll('.people-line').map((line) => line.querySelectorAll('.person').map((p) => p.textContent));

test('a big household is a photo: everybody by name on short lines, always in the same place, and the last one selected', async () => {
  const photo = [['Alex', 'Bo', 'Daan', '\u00c9mile', 'Kees'], ['Noor', 'Robin', 'Sam', 'Zo\u00eb']];
  await withPeople(['Zo\u00eb', 'Kees', 'Bo', '\u00c9mile', 'Noor', 'Daan'], async () => {
    const page = await start({ url: 'http://127.0.0.1/?view=tv' });
    assert.ok(page.screen.querySelector('.opening').classList.contains('is-photo'));
    assert.deepEqual(faces(page), photo);
    assert.equal(focused(page).textContent, 'Alex', 'just the name');

    // Right at the end of a line goes on with the next one, so left and right alone reach everybody.
    const seen = ['Alex'];
    for (let i = 0; i < 8; i++) { page.press('ArrowRight'); seen.push(focused(page).textContent); }
    assert.deepEqual(seen, photo.flat());
    page.press('ArrowRight');
    assert.equal(focused(page).textContent, 'Zo\u00eb', 'the last one is the end');
    page.press('ArrowUp');
    assert.equal(focused(page).textContent, '\u00c9mile', 'straight up');
    page.press('ArrowRight', 'ArrowDown');
    assert.equal(focused(page).textContent, 'Zo\u00eb', 'nobody is right below, so the last one of that line');
    page.press('ArrowLeft', 'ArrowLeft', 'ArrowLeft', 'ArrowLeft');
    assert.equal(focused(page).textContent, 'Kees');

    // Somebody else watches: nobody moves, and next time the selection starts on them.
    page.press('ArrowDown', 'ArrowLeft', 'Enter');
    assert.ok(page.screen.querySelectorAll('.card').length > 10);
    page.leave.click();
    assert.deepEqual(faces(page), photo);
    assert.equal(focused(page).textContent, 'Sam');

    const desk = await start({ url: 'http://127.0.0.1/?view=desktop' });
    assert.deepEqual(faces(desk), photo);
    assert.equal(document.activeElement.textContent, 'Alex');
    const phone = await start({ url: 'http://127.0.0.1/?view=phone' });
    assert.deepEqual(faces(phone).flat(), photo.flat());
    assert.equal(phone.screen.querySelector('.person-last').textContent, 'Alex');
  });
  await withPeople(['Bo'], async () => {
    const page = await start({ url: 'http://127.0.0.1/?view=tv' });
    assert.ok(!page.screen.querySelector('.opening').classList.contains('is-photo'), 'four people stand side by side');
    assert.deepEqual(faces(page), [['Continue as Alex', 'Sam', 'Robin', 'Bo']]);
  });
});

test('the lines of the photo are short and about equally long, however many people there are', () => {
  const lines = (n) => photoLines(Array.from({ length: n }, (_, i) => i));
  const counts = Object.fromEntries([5, 6, 7, 9, 12, 13, 14, 19, 24].map((n) => [n, lines(n).map((line) => line.length)]));
  assert.deepEqual(counts, { 5: [5], 6: [3, 3], 7: [4, 3], 9: [5, 4], 12: [6, 6], 13: [5, 4, 4], 14: [5, 5, 4], 19: [5, 5, 5, 4], 24: [6, 6, 6, 6] });
  for (let n = 1; n <= 40; n++) assert.deepEqual(lines(n).flat(), Array.from({ length: n }, (_, i) => i));
});

test('the codes on the preview bar are those of the sample, and exist only in ?demo=1', async () => {
  const { HOUSEHOLDS } = await import('../site/data/households.js');
  const page = await start({ url: 'http://127.0.0.1/?demo=1&view=tv' });
  const buttons = document.querySelector('#deck').querySelectorAll('[data-code]');
  assert.deepEqual(buttons.map((b) => b.dataset.code), HOUSEHOLDS.map((h) => h.code));
  for (const h of HOUSEHOLDS) assert.match(h.code, /^[2-9A-HJKMNP-Z]{8}$/);
  assert.ok(page.screen);
});

test('the language changes at once, and belongs to one person', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/settings` });
    page.screen.querySelector('.setting').click();
    const choices = page.screen.querySelector('.ask-buttons').querySelectorAll('.btn').map((b) => b.textContent);
    assert.equal(choices.length, languages().length);
    assert.ok(choices.includes('English') && choices.includes('Nederlands') && choices.includes('Deutsch'));
    pick(page, 'Nederlands');
    assert.equal(page.screen.querySelector('.ask'), null);
    assert.equal(page.screen.querySelector('.setting').textContent, 'TaalNederlands', view);
    assert.equal(document.activeElement, page.screen.querySelector('.setting'), 'still on the same line');
    page.press('Escape');
    assert.match(page.screen.textContent, /Verder kijken/);
    const sam = await reload(page, `http://127.0.0.1/?view=${view}&profile=sam#/home`);
    assert.match(sam.screen.textContent, /Continue watching/);
    const alex = await reload(page, `http://127.0.0.1/?view=${view}&profile=alex#/title/orbital-horizon`);
    assert.match(alex.screen.textContent, /Verder met S2 A3/);
    plainOptions();
  }
  const dutch = await start({ url: 'http://127.0.0.1/?view=tv', language: 'nl-NL' });
  assert.match(dutch.screen.textContent, /^Wie kijkt er\?Verder als Alex/);
  plainOptions();
});

test('settings with a mouse, touch and a remote: the choices open, close and count', async () => {
  const page = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/settings' });
  page.press('ArrowDown', 'ArrowDown', 'ArrowDown', 'Enter');
  assert.equal(focused(page).textContent, 'After 3 episodes', 'the present choice has the focus');
  assert.equal(page.screen.querySelector('.ask').querySelectorAll('button').length, 11);
  page.press('Escape');
  assert.equal(focused(page).textContent, 'Ask if I’m still watchingAfter 3 episodes');
  page.press('Enter', 'ArrowUp', 'ArrowUp', 'ArrowUp', 'Enter');
  assert.equal(store.me.options.askAfter, 1);
  assert.equal(focused(page).textContent, 'Ask if I’m still watchingAfter 1 episode');
  plainOptions();
  const desktop = await start({ url: 'http://127.0.0.1/?view=desktop&profile=alex#/settings' });
  desktop.screen.querySelectorAll('.setting')[3].click();
  const ask = desktop.screen.querySelector('.ask');
  ask.fire('click');
  assert.equal(desktop.screen.querySelector('.ask'), null, 'a click beside it closes it');
  assert.equal(document.activeElement.textContent, 'AudioOriginal language');
  plainOptions();
});

test('search with nothing typed shows what is popular, and Saved shows more like what was saved', async () => {
  const byPopularity = [...CATALOG].sort((a, b) => b.popularity - a.popularity).map((t) => t.name);
  for (const view of ['tv', 'desktop', 'phone']) {
    const page = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/search` });
    const menu = page.screen.querySelector(view === 'tv' ? '.search-window' : '.search-menu');
    const row = menu.querySelector('.row');
    assert.equal(row.querySelector('h2').textContent, 'Popular now');
    assert.deepEqual(row.querySelectorAll('.card').map((c) => c.getAttribute('aria-label')), byPopularity.slice(0, 12));
    row.querySelector('.card').click();
    assert.match(page.screen.querySelector(view === 'phone' ? '.title-text' : '.stage-text').textContent, /Save/);
    const saved = await start({ url: `http://127.0.0.1/?view=${view}&profile=alex#/saved` });
    const more = saved.screen.querySelectorAll('.row').at(-1);
    assert.equal(more.querySelector('h2').textContent, `Because you saved ${title(store.me.saved[0]).name}`);
    const names = more.querySelectorAll('.card').map((c) => c.getAttribute('aria-label'));
    assert.ok(names.length >= 4 && names.every((n) => !store.me.saved.map((id) => title(id).name).includes(n)));
  }
  const tv = await start({ url: 'http://127.0.0.1/?view=tv&profile=alex#/search' });
  tv.press('ArrowRight');
  assert.equal(heading(tv), 'Popular now');
  assert.ok(tv.screen.querySelector('.search-menu'), 'search column stays in view');
});
