// A service that shows no trailers (without `COUCH_TRAILERS=on`) also takes away the setting about them.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

const { fetch: realFetch, setInterval: realInterval, setTimeout: realTimeout } = globalThis;
globalThis.setInterval = (...args) => { const t = realInterval(...args); t.unref(); return t; };
globalThis.setTimeout = (...args) => { const t = realTimeout(...args); t.unref(); return t; };

let svc;
let run = 0;
before(async () => { svc = await startFakeService(); });
after(async () => { globalThis.fetch = realFetch; await svc.close(); });

// What the service says about its health, with `more` in it.
function healthWith(more) {
  globalThis.fetch = async (url, options) => {
    const reply = await realFetch(url, options);
    if (!String(url).includes('/api/health')) return reply;
    return new Response(JSON.stringify({ ...await reply.json(), ...more }), { status: reply.status, headers: { 'content-type': 'application/json' } });
  };
}

async function settingsOn(view) {
  const page = install({ url: `${svc.origin}/?view=${view}&lang=en&profile=maple-nora#/settings` });
  page.stored.set('couch-device', JSON.stringify({ token: svc.issueToken('maple'), household: 'maple', images: IMAGES_PREFIX }));
  await import(`../site/js/main.js?trailers=${run++}`);
  const lines = () => page.screen.querySelectorAll('.setting-name').map((n) => n.textContent);
  const until = Date.now() + 4000;
  while (!lines().length && Date.now() < until) {
    page.screen.querySelectorAll('.person')[0]?.click();
    await new Promise((r) => { realTimeout(r, 15); });
  }
  return lines();
}

test('the setting about trailers is there, unless the service has none', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    healthWith({});
    const usual = await settingsOn(view);
    assert.ok(usual.some((line) => line.startsWith('Trailers')), `${view}: ${usual}`);
    healthWith({ trailers: false });
    const without = await settingsOn(view);
    assert.deepEqual(without, usual.filter((line) => !line.startsWith('Trailers')), view);
  }
});

test('the sample asks YouTube for nothing, unless its address says trailers=on', async () => {
  for (const view of ['tv', 'desktop', 'phone']) {
    for (const [more, has] of [['', false], ['&trailers=on', true], ['&trailers=off', false]]) {
      const open = async (hash) => {
        const page = install({ url: `http://127.0.0.1/?demo=1&view=${view}&chrome=0&lang=en&find=0&profile=alex${more}#${hash}` });
        await import(`../site/js/main.js?trailers=${run++}`);
        return page;
      };
      const title = await open('/title/sintel');
      if (view !== 'tv') assert.equal(Boolean(title.screen.querySelector('.btn-trailer')), has, `${view}${more}`);
      const lines = (await open('/settings')).screen.querySelectorAll('.setting-name').map((n) => n.textContent);
      assert.ok(lines.length > 3);
      assert.equal(lines.some((line) => line.startsWith('Trailers')), has, `${view}${more}: ${lines}`);
    }
  }
});
