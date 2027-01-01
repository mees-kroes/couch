// What the last security look found on the side of the page: "too many questions" is not "this film is gone",
// and "Sent, thank you" is only said when it was written down.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { createDiary } from '../site/js/diary.js';
import { resetServiceSource, source } from '../site/js/source.js';
import { install } from './fake-dom.mjs';
import { IMAGES_PREFIX, startFakeService } from './fake-service.mjs';

let svc;

before(async () => { svc = await startFakeService(); });
after(async () => { await svc.close(); });
beforeEach(async () => {
  svc.state.resetMutable();
  install({ url: `${svc.origin}/?view=desktop` });
  const token = svc.issueToken('maple');
  localStorage.setItem('couch-device', JSON.stringify({ token, household: 'maple', images: IMAGES_PREFIX }));
  resetServiceSource();
  await source.health();
});

test('a film that starts while the service is busy waits its turn, and is never called broken', async () => {
  svc.state.playBusy = 1;
  const asked = Date.now();
  const started = await source.playStart('maple-nora', { id: 'movie-2001' });
  assert.equal(started.ok, true, JSON.stringify(started));
  assert.ok(Date.now() - asked >= 950, 'waited as long as it was told');
  assert.equal(svc.state.playStarts.length, 1);

  // Looking ahead is only for speed: that gives up at once.
  svc.state.playBusy = 1;
  const early = await source.playStart('maple-nora', { id: 'movie-2002' }, { early: true });
  assert.equal(early.ok, false);
  assert.equal(svc.state.playBusy, 0);
});

test('"Something is wrong" that arrives but is not written down is kept, and told again later', async () => {
  const d = createDiary();
  d.start({ view: 'desktop' }, { isDemo: false });
  svc.state.diaryForgets = true;
  assert.equal((await d.reportTrouble({ screen: 'home' })).sent, false);
  svc.state.diaryForgets = false;
  assert.equal((await d.flush()).ok, true);
  assert.equal(svc.state.diaryReports.at(-1).body.trouble.screen, 'home');
  // Once is enough.
  d.step('open', 'home');
  await d.flush();
  assert.equal(svc.state.diaryReports.at(-1).body.trouble, undefined);
  d.reset();
});
