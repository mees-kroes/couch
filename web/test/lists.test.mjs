// What a page finds in the DOM is no ordinary list: it has no find, filter or map. The pretend browser of these tests is kinder.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

const JS = new URL('../site/js/', import.meta.url);
const LIST_ONLY = 'at|concat|every|filter|find|findIndex|findLast|flatMap|includes|indexOf|join|map|reduce|reverse|slice|some|sort';

test('nothing found in the page is used as an ordinary list without being made one', () => {
  const found = new RegExp(`querySelectorAll\\([^()]*(?:\\([^()]*\\)[^()]*)*\\)(?:\\s*\\?\\?\\s*\\[\\])?\\)?\\s*\\??\\.(?:${LIST_ONLY})\\(`);
  const wrong = readdirSync(JS).filter((name) => name.endsWith('.js')).flatMap((name) => readFileSync(new URL(name, JS), 'utf8').split('\n')
    .map((line, i) => ({ line, at: `${name}:${i + 1}` })).filter(({ line }) => found.test(line)).map(({ at }) => at));
  assert.deepEqual(wrong, []);
});
