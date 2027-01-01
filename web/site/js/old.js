/* Classic ES5 script for browsers without ES modules (e.g. Samsung TVs before 2020).
 * Redirects once to t56/ with the same query and hash, and never loops. */
(function () {
  'use strict';
  if (typeof location === 'undefined') return;
  var path = location.pathname || '/';
  if (/(?:^|\/)t56(?:\/|$)/.test(path)) return;
  var KEY = 'couch-t56';
  try {
    if (typeof sessionStorage !== 'undefined' && sessionStorage.getItem(KEY) === '1') return;
    if (typeof sessionStorage !== 'undefined') sessionStorage.setItem(KEY, '1');
  } catch (e) {
    if (typeof window !== 'undefined' && window.name === KEY) return;
    try { if (typeof window !== 'undefined') window.name = KEY; } catch (e2) { return; }
  }
  var dir = path.replace(/[^/]*$/, '');
  if (dir.charAt(dir.length - 1) !== '/') dir += '/';
  var target = dir + 't56/' + (location.search || '') + (location.hash || '');
  if (typeof location.replace === 'function') location.replace(target);
  else location.href = target;
})();
