import assert from 'node:assert/strict';
import { test } from 'node:test';
import vm from 'node:vm';
import { regionCodes, regionsSnippet } from './regions.mjs';

const oldBrowser = (languages) => {
  const context = vm.createContext({});
  vm.runInContext('delete Intl.DisplayNames', context);
  vm.runInContext(regionsSnippet(languages), context);
  return (code, language, type = 'region') => vm.runInContext(`new Intl.DisplayNames([${JSON.stringify(language)}], { type: '${type}' }).of(${JSON.stringify(code)})`, context);
};

test('an old browser names every country the way a new one does', () => {
  const languages = ['nl', 'en', 'it', 'sq', 'el'];
  const nameOf = oldBrowser(languages);
  assert.equal(nameOf('GB', 'nl'), 'Verenigd Koninkrijk');
  assert.equal(nameOf('IT', 'nl'), 'Italië');
  assert.equal(nameOf('AL', 'nl'), 'Albanië');
  for (const language of languages) {
    const real = new Intl.DisplayNames([language], { type: 'region' });
    for (const code of regionCodes()) assert.equal(nameOf(code, language), real.of(code), `${code} in ${language}`);
  }
});

test('what it does not know stays a code, and it only names countries', () => {
  const nameOf = oldBrowser(['nl']);
  assert.equal(nameOf('QQ', 'nl'), 'QQ');
  assert.throws(() => nameOf('GB', 'xx'));
  assert.throws(() => nameOf('en', 'nl', 'language'));
});

test('a browser that can do it itself is left alone', () => {
  const context = vm.createContext({});
  vm.runInContext('var before = Intl.DisplayNames;', context);
  vm.runInContext(regionsSnippet(['nl']), context);
  assert.equal(vm.runInContext('Intl.DisplayNames === before', context), true);
});
