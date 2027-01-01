import assert from 'node:assert/strict';
import { test } from 'node:test';
import { enableDemo } from '../site/js/demo.js';
import { check, parse } from '../site/js/routes.js';
import { HOME, RECENT_MS, backdropTitle, makeSession, openingOrder, stackFor } from '../site/js/session.js';

enableDemo();

const stack = [{ route: { name: 'home' }, snap: { focus: { row: 4, cols: [['for-you', 3]] } } }, { route: { name: 'title', id: 'orbital-horizon' }, snap: null }];
const session = makeSession('sam', stack, 'orbital-horizon', 1000);

test('the same person gets the whole position back, another person gets Home', () => {
  assert.equal(stackFor(session, 'sam'), stack);
  assert.deepEqual(stackFor(session, 'alex'), [HOME]);
  assert.deepEqual(stackFor(null, 'alex'), [HOME]);
});

test('the last page shows only when it was recent', () => {
  assert.equal(backdropTitle(session, 1000 + RECENT_MS - 1), 'orbital-horizon');
  assert.equal(backdropTitle(session, 1000 + RECENT_MS), null);
  assert.equal(backdropTitle(session, 0), null);
  assert.equal(backdropTitle(null, 0), null);
});

test('the last person comes first', () => {
  assert.deepEqual(openingOrder(session, ['alex', 'sam', 'robin']), ['sam', 'alex', 'robin']);
});

test('routes let through only known screens and titles', () => {
  assert.deepEqual(parse('#/title/orbital-horizon'), { name: 'title', id: 'orbital-horizon' });
  assert.deepEqual(parse('#/play/orbital-horizon/2/3'), { name: 'play', id: 'orbital-horizon', s: 2, e: 3 });
  assert.deepEqual(parse('#/channel/harbour-one'), { name: 'play', channel: 'harbour-one' });
  for (const bad of ['', '#/movies', '#/title/<img>', '#/play/orbital-horizon/9/9', '#/constructor']) assert.equal(parse(bad), null, bad);
  assert.equal(check({ name: 'opening' }), null);
});

test('Saved, Pick for me and Settings have an address, and the old avatar page leads to Settings', () => {
  assert.deepEqual(parse('#/saved'), { name: 'saved' });
  assert.deepEqual(parse('#/pick'), { name: 'pick' });
  assert.deepEqual(parse('#/settings'), { name: 'settings' });
  assert.deepEqual(parse('#/me'), { name: 'settings' });
});
