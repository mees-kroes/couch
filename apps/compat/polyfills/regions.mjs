// Names of countries for browsers that cannot make them themselves (Intl.DisplayNames came with Chrome 81).
// The build asks Node for them, in every language the site speaks, and puts them into the bundle as plain text.
const NO_COUNTRY = new Set(['EU', 'EZ', 'QO', 'UN', 'XA', 'XB', 'ZZ']);

export function regionCodes() {
  const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';
  const english = new Intl.DisplayNames(['en'], { type: 'region' });
  const codes = [];
  for (const one of letters) {
    for (const two of letters) {
      const code = one + two;
      if (!NO_COUNTRY.has(code) && english.of(code) !== code) codes.push(code);
    }
  }
  return codes;
}

export function regionsSnippet(languages) {
  const codes = regionCodes();
  const names = {};
  for (const language of languages) {
    const made = new Intl.DisplayNames([language], { type: 'region' });
    names[language] = codes.map((code) => made.of(code).replace(/\|/g, ' ')).join('|');
  }
  // ES5: this runs before anything else, in the oldest browser there is.
  return `(function () {
  if (typeof Intl === 'undefined' || Intl.DisplayNames) return;
  var codes = ${JSON.stringify(codes.join(''))};
  var names = ${JSON.stringify(names)};
  var lists = {};
  function DisplayNames(locales, options) {
    var language = String([].concat(locales)[0]);
    if (!options || options.type !== 'region' || !Object.prototype.hasOwnProperty.call(names, language)) throw new RangeError('no names for this');
    this.list = lists[language] || (lists[language] = names[language].split('|'));
  }
  DisplayNames.prototype.of = function (code) {
    var at = codes.indexOf(code);
    while (at > 0 && at % 2) at = codes.indexOf(code, at + 1);
    return at < 0 ? code : this.list[at / 2];
  };
  Object.defineProperty(Intl, 'DisplayNames', { value: DisplayNames, configurable: true, writable: true });
})();
`;
}
