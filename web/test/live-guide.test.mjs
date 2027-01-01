import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';
import { forgetLines, forgetMine } from '../site/js/live-data.js';

const { setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

let svc;
let run = 0;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(() => {
  svc.state.away = false;
  svc.state.awayNetworkDrop = false;
  svc.state.notReadyProfiles.clear();
  svc.state.requests.length = 0;
  svc.state.resetMutable();
  svc.state.hasLiveTv = true;
  forgetLines();
  forgetMine();
});

function deviceEntries(household = 'maple') {
  const token = svc.issueToken(household);
  return [['couch-device', JSON.stringify({ token, household, images: IMAGES_PREFIX })]];
}

async function openApp(path, { storedEntries = [] } = {}) {
  const page = install({ url: `${svc.origin}${path}` });
  for (const [k, v] of storedEntries) page.stored.set(k, v);
  await import(`../site/js/main.js?lg=${run++}`);
  return page;
}

const waitMs = (ms = 20) => new Promise((r) => realTimeout(r, ms));
async function waitUntil(check, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await waitMs(15);
  }
  throw new Error('Timed out waiting for condition');
}

test('Part 1 TV & Desktop: live picture tiles with number + name, programme line (no times, no logo plate), bottom progress line, centered logo fallback, and no-guide fallback', async () => {
  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);

  // Two rows of chips (lists + kinds), no heading on TV.
  assert.equal(tv.screen.querySelector('.live-heading'), null, 'no heading on TV');
  const listRow = tv.screen.querySelector('.live-chip-lists');
  const kindRow = tv.screen.querySelector('.live-chip-kinds');
  const listChips = listRow.querySelectorAll('.live-chip');
  assert.equal(listChips[0].dataset.list, 'mine', 'Your channels comes first');
  assert.equal(listRow.querySelector('.live-chip.is-current').dataset.list, 'nl', 'opens on own country');
  assert.equal(kindRow.querySelector('.live-chip.is-current').dataset.kind, 'all', 'opens on All channels');

  // Every TV grid row has at most 4 tiles.
  const gridRows = tv.screen.querySelectorAll('.live-grid-row');
  assert.ok(gridRows.length > 0);
  for (const row of gridRows) {
    assert.ok(row.querySelectorAll('.live-tile').length <= 4, 'TV puts at most 4 tiles per row');
  }

  // Beacon One (ch-nl-1): live picture inside .face.live-face, thin bar on lower edge, no .live-plate, number + name on line 1, programme on line 2 (no times).
  const beacon = tv.screen.querySelectorAll('.live-tile').find((t) => t.dataset.channel === 'ch-nl-1');
  assert.ok(beacon, 'Beacon One tile rendered');
  const still = beacon.querySelector('.live-still');
  assert.ok(still, 'still image present');
  assert.equal(still.getAttribute('src'), `${IMAGES_PREFIX}programme/prog-1.jpg`);
  assert.equal(beacon.querySelector('.live-plate'), null, 'no logo plate over picture');
  assert.ok(beacon.querySelector('.live-face')?.querySelector('.bar')?.querySelector('i'), 'thin progress line on lower edge of .live-face');
  assert.equal(beacon.querySelector('.live-num').textContent, '1');
  assert.equal(beacon.querySelector('.live-name').textContent, 'Beacon One');
  assert.equal(beacon.querySelector('.live-sub').textContent, 'Evening Hour 1');
  assert.doesNotMatch(beacon.querySelector('.live-sub').textContent, /\d{2}:\d{2}\s*-\s*\d{2}:\d{2}/, 'no time range on tiles');

  // Picture 404 -> falls back cleanly to dark tile with logo large in the middle (.live-center).
  still.fire('error');
  assert.ok(beacon.querySelector('.live-pic').classList.contains('is-no-pic'));
  assert.equal(beacon.querySelector('.live-still'), null);
  assert.ok(beacon.querySelector('.live-center')?.querySelector('.ch-logo'), '404 picture falls back to centered logo');

  // Ink Network (ch-dark-logo) has NO now.picture -> dark tile with large centered logo from the start.
  const ink = tv.screen.querySelectorAll('.live-tile').find((t) => t.dataset.channel === 'ch-dark-logo');
  assert.ok(ink, 'Ink Network tile rendered');
  assert.ok(ink.querySelector('.live-pic').classList.contains('is-no-pic'));
  assert.equal(ink.querySelector('.live-still'), null);
  assert.ok(ink.querySelector('.live-center')?.querySelector('.ch-logo'));
  assert.equal(ink.querySelector('.live-name').textContent, 'Ink Network');
  assert.equal(ink.querySelector('.live-sub').textContent, 'Evening Hour 2');

  // Plain Wave (ch-no-logo) has NO guide -> only line 1 (number + channel name), no line 2, no bar.
  const plain = tv.screen.querySelectorAll('.live-tile').find((t) => t.dataset.channel === 'ch-no-logo');
  assert.ok(plain, 'Plain Wave tile rendered');
  assert.ok(plain.classList.contains('is-no-guide'));
  assert.equal(plain.querySelector('.live-name').textContent, 'Plain Wave');
  assert.equal(plain.querySelector('.live-sub'), null);
  assert.equal(plain.querySelector('.bar'), null);

  tv.press('Escape');
  tv.press('Escape');
  await waitMs(40);
  forgetLines(); // fresh device for Desktop so TV's simulated 404 pause does not carry over

  // Desktop: heading, two rows of chips, auto-column grid with same tiles.
  const desk = await openApp('/?view=desktop&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => desk.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  assert.equal(desk.screen.querySelector('.live-heading').textContent, 'Live TV');
  assert.ok(desk.screen.querySelector('.live-grid'), 'desktop uses .live-grid');
  const deskBeacon = desk.screen.querySelectorAll('.live-tile').find((t) => t.dataset.channel === 'ch-nl-1');
  assert.equal(deskBeacon.querySelector('.live-still').getAttribute('src'), `${IMAGES_PREFIX}programme/prog-1.jpg`);
  assert.equal(deskBeacon.querySelector('.live-plate'), null);
  assert.equal(deskBeacon.querySelector('.live-name').textContent, 'Beacon One');
  assert.equal(deskBeacon.querySelector('.live-sub').textContent, 'Evening Hour 1');
  assert.equal(desk.screen.querySelector('.stage-text'), null, 'no takeover stage on Live TV');
  desk.press('Escape');
});

test('Part 1 Phone: heading, two chip rows, 96px rows with 128x72 live picture, number + name, what is on, thin bar, and no wide top picture', async () => {
  const phone = await openApp('/?view=phone&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => phone.screen.querySelectorAll('.channel-row[data-channel]').length > 0);

  // The wide top picture is gone.
  assert.equal(phone.screen.querySelector('.live-phone-top'), null, 'wide top picture removed');

  // Two rows of chips (lists + kinds).
  const listRow = phone.screen.querySelector('.live-chips-lists');
  const kindRow = phone.screen.querySelector('.live-chips-kinds');
  assert.equal(listRow.hidden, false);
  assert.equal(kindRow.hidden, false);

  // First guided row (Beacon One) has 128x72 .channel-pic with live still, number + name, programme, thin bar, dots button.
  const firstRow = phone.screen.querySelector('.channel-row');
  assert.equal(firstRow.dataset.channel, 'ch-nl-1');
  assert.equal(firstRow.querySelector('.channel-pic').querySelector('.live-still').getAttribute('src'), `${IMAGES_PREFIX}programme/prog-1.jpg`);
  assert.equal(firstRow.querySelector('.live-num').textContent, '1');
  assert.equal(firstRow.querySelector('.channel-name').textContent, 'Beacon One');
  assert.equal(firstRow.querySelector('.channel-now').textContent, 'Evening Hour 1');
  assert.ok(firstRow.querySelector('.bar')?.querySelector('i'));
  assert.ok(phone.screen.querySelector('.channel-menu'), 'dots button stays at the right');

  // Second row (Ink Network) has no picture -> centered logo inside .channel-pic.
  const inkRow = phone.screen.querySelectorAll('.channel-row').find((r) => r.dataset.channel === 'ch-dark-logo');
  assert.ok(inkRow.querySelector('.channel-pic').querySelector('.live-center').querySelector('.ch-logo'));

  // Choosing "Your channels" hides the kinds row.
  listRow.querySelectorAll('.live-chip').find((b) => b.dataset.list === 'mine').click();
  await waitUntil(() => kindRow.hidden);
  assert.equal(kindRow.hidden, true, 'no second chip row for Your channels');
});

test('Part 1 live clock & rollover: progress and programme advance in place without focus jump, and GET /api/live refreshes at most once per minute', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  const liveCountStart = svc.state.requests.filter((r) => r.path === '/api/live').length;
  const tv2 = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  for (let i = 0; i < 80 && tv2.screen.querySelectorAll('.live-tile[data-channel]').length < 4; i++) await new Promise((r) => setImmediate(r));
  for (let i = 0; i < 80 && svc.state.requests.filter((r) => r.path === '/api/live').length <= liveCountStart; i++) await new Promise((r) => setImmediate(r));

  const tile = tv2.screen.querySelector('.live-tile.is-focus');
  assert.equal(tile.dataset.channel, 'ch-nl-1');
  assert.equal(tile.querySelector('.live-name').textContent, 'Beacon One');
  assert.equal(tile.querySelector('.live-sub').textContent, 'Evening Hour 1');
  const readScale = () => parseFloat(tile.querySelector('.live-face').querySelector('.bar').querySelector('i').style.transform.match(/scaleX\(([\d.]+)\)/)[1]);
  const scaleBefore = readScale();

  // Advance 15 minutes -> progress bar moves in place without replacing focused DOM node!
  t.mock.timers.tick(15 * 60 * 1000);
  const scaleAfter = readScale();
  assert.ok(scaleAfter > scaleBefore, `progress bar advanced (${scaleBefore} -> ${scaleAfter})`);
  assert.equal(tv2.screen.querySelector('.live-tile.is-focus'), tile, 'same DOM tile remains focused (no jump)');

  // Advance 26 more minutes past now.endAt (41m total > +40m endAt) -> next programme takes its place immediately!
  const reqsBeforeRollover = svc.state.requests.filter((r) => r.path === '/api/live').length;
  t.mock.timers.tick(26 * 60 * 1000);
  assert.equal(tile.querySelector('.live-sub').textContent, 'Late Edition 1', 'next programme takes its place immediately');
  const stills = tile.querySelectorAll('.live-still');
  assert.equal(stills[stills.length - 1].getAttribute('src'), `${IMAGES_PREFIX}programme/late-1.jpg`, 'next programme picture swaps in');
  assert.equal(tv2.screen.querySelector('.live-tile.is-focus'), tile, 'focus stayed on the exact same DOM node across rollover');

  // Re-asks /api/live after programme ended.
  for (let i = 0; i < 80 && svc.state.requests.filter((r) => r.path === '/api/live').length <= reqsBeforeRollover; i++) await new Promise((r) => setImmediate(r));
  assert.ok(svc.state.requests.filter((r) => r.path === '/api/live').length > reqsBeforeRollover, 're-asked /api/live after programme ended');

  // Direct 60s throttle test: 3 programmes ending 10s apart trigger at most 1 refresh per minute.
  const { LiveGuideTracker } = await import('../site/js/live-view.js');
  let refreshes = 0;
  const now = Date.now();
  const tracker = new LiveGuideTracker({ onRefresh: () => { refreshes += 1; } });
  tracker.setChannels([
    { id: 'a', now: { endAt: now + 5000 } },
    { id: 'b', now: { endAt: now + 15000 } },
    { id: 'c', now: { endAt: now + 25000 } },
  ], { fetched: true });
  t.mock.timers.tick(30000);
  assert.equal(refreshes, 0, 'throttled within 60s of initial fetch');
  t.mock.timers.tick(31000);
  assert.equal(refreshes, 1, 'fires once at 60s mark for all three ended programmes');
  tracker.stop();
  t.mock.timers.reset();
});

test('Part 1 virtualization & TV CSS compliance: pictures load only near screen, and live.css / live-player.css / waiting.css obey Chromium 56 TV rules', async () => {
  // Parse every rule (including inside @-blocks) so both .tv rules and shared unscoped rules read by a TV are checked.
  const collectRules = (src, atRule = null) => {
    const out = [];
    let i = 0;
    while (i < src.length) {
      const open = src.indexOf('{', i);
      if (open < 0) break;
      const head = src.slice(i, open).trim();
      let depth = 1;
      let j = open + 1;
      while (j < src.length && depth > 0) {
        if (src[j] === '{') depth += 1;
        else if (src[j] === '}') depth -= 1;
        j += 1;
      }
      const body = src.slice(open + 1, j - 1).trim();
      if (head.startsWith('@')) {
        if (body.includes('{')) out.push(...collectRules(body, head));
      } else if (head) {
        out.push({ sel: head, body, atRule });
      }
      i = j;
    }
    return out;
  };
  for (const name of ['live.css', 'live-player.css', 'waiting.css']) {
    const css = readFileSync(new URL(`../site/css/${name}`, import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    for (const { sel, body, atRule } of collectRules(css)) {
      const parts = sel.split(',').map((s) => s.trim()).filter(Boolean);
      const tvParts = parts.filter((s) => !/^\.(desk|phone)\b/.test(s) && !/^:(?:is|where)\(\s*\.(?:desk|phone)\b/.test(s));
      if (!tvParts.length) continue;
      const rule = `${sel} { ${body} }`;
      assert.ok(!atRule || !/@container\b/.test(atRule), `${name} TV rule inside @container: ${atRule} { ${rule} }`);
      assert.ok(!/\bdisplay:\s*grid\b/.test(body), `${name} TV no grid: ${rule}`);
      assert.ok(!/\baspect-ratio\b/.test(body), `${name} TV no aspect-ratio: ${rule}`);
      assert.ok(!/:has\(|:focus-visible|:focus-within|:is\(|:where\(/.test(sel), `${name} TV no modern pseudo: ${rule}`);
      assert.ok(!/:not\([^)]*,[^)]*\)/.test(sel), `${name} TV no selector list in :not(): ${rule}`);
      assert.ok(!/\bbackdrop-filter\b/.test(body), `${name} TV no backdrop-filter: ${rule}`);
      assert.ok(!/\bcq[wh]\b/.test(body), `${name} TV no container units: ${rule}`);
      assert.ok(!/(?:^|[;\s])(?:row-|column-)?gap\s*:/.test(body), `${name} TV no flex gap: ${rule}`);
      assert.ok(!/(?:^|[;\s])inset(?:-(?:block|inline))?\s*:/.test(body), `${name} TV no inset shorthand: ${rule}`);
      assert.ok(!/\brgba?\(\s*[\d.]+%?\s+[\d.]+%?|\bhsla?\(\s*[\d.]+(?:deg|rad|turn)?\s+[\d.]+%|\brgba?\([^)]*\/|\bhsla?\([^)]*\/|#[0-9a-fA-F]{4}\b|#[0-9a-fA-F]{8}\b/.test(body), `${name} TV no CSS Color 4 syntax: ${rule}`);
      assert.ok(!/\b(?:min|max|clamp)\(/.test(body), `${name} TV no CSS math functions: ${rule}`);
      if (tvParts.some((s) => /^\.tv\b/.test(s))) {
        for (const [, size] of body.matchAll(/font-size:\s*([\d.]+)px/g)) {
          assert.ok(Number(size) >= 28, `${name} .tv font >= 28px: ${rule}`);
        }
      }
    }
  }

  // TV virtualization with 380 channels: only rows near focus materialize and load images.
  const tv = await openApp('/?view=tv&profile=maple-nora#/live', { storedEntries: deviceEntries('maple') });
  await waitUntil(() => tv.screen.querySelectorAll('.live-tile[data-channel]').length >= 4);
  const initialCount = tv.screen.querySelectorAll('.live-tile').length;
  assert.ok(initialCount > 0 && initialCount <= 20, `only near-screen tiles materialized (${initialCount} of 380)`);
  const allImgs = tv.screen.querySelectorAll('img');
  assert.ok(allImgs.length > 0 && allImgs.length <= 40, `only near-screen images exist (${allImgs.length})`);

  // Move far down -> distant top rows are recycled and new near rows hydrate!
  for (let i = 0; i < 10; i++) tv.press('ArrowDown');
  const firstRowStillThere = tv.screen.querySelectorAll('.live-tile').some((n) => n.dataset.channel === 'ch-nl-1');
  assert.equal(firstRowStillThere, false, 'far above rows unloaded when focus moves down');
  assert.ok(tv.screen.querySelectorAll('.live-tile').length <= 20, 'bounded DOM size after scrolling');
});
