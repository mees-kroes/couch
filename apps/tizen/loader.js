/* Minimal immutable Samsung Tizen TV boot loader (ES5 / Chromium 56 compatible).
 *
 * Everything changeable (AVPlay adapter, abilities, remote key mappings, words, styles,
 * and the Couch app itself) is served fresh from <server>/t56/ on every launch.
 * This package keeps only:
 *   - Default server URL (overridable at build time via COUCH_DEFAULT_SERVER)
 *   - Server address screen when no default is set or when the user chooses Change address
 *   - Loader for <server>/t56/css/app.css, <server>/t56/js/tizen.js, <server>/t56/js/app.js
 *   - Last-working-version offline cache in localStorage (server version always wins)
 *   - window.CouchShell.about() (model, Tizen version, package version)
 */
(function (root) {
  'use strict';

  var PACKAGE_VERSION = '0.6.0';
  // Single place for the default server URL. Set COUCH_DEFAULT_SERVER=... when running build.sh (empty = ask).
  var DEFAULT_SERVER_URL = '';
  var STORAGE_KEY = 'couch-shell-server-url';
  var PENDING_KEY = 'couch-shell-pending-input';
  var OFFLINE_CACHE_KEY = 'couch-shell-offline-v1';
  var START_TIMEOUT_MS = 10000;
  var HTTPS_FIRST_SLICE_MS = 5000;

  // Built-in minimal fallback copy used only before the first successful server load.
  var FALLBACK_STRINGS = {
    en: {
      setupTitle: 'Where is Couch?',
      setupHint: 'Enter the address of your Couch server, for example couch.example.org. You only do this once.',
      connect: 'Open Couch',
      cancel: 'Back',
      badAddress: 'That address does not look right. Try something like couch.example.org.',
      offlineTitle: 'Couch cannot be reached',
      offlineHint: 'Check that your Couch server is on and connected to the same network.',
      retry: 'Try again',
      changeAddress: 'Change address',
    },
    nl: {
      setupTitle: 'Waar staat Couch?',
      setupHint: 'Vul het adres van je Couch-server in, bijvoorbeeld couch.example.org. Dit doe je maar één keer.',
      connect: 'Open Couch',
      cancel: 'Terug',
      badAddress: 'Dat adres klopt niet. Probeer bijvoorbeeld couch.example.org.',
      offlineTitle: 'Couch is niet bereikbaar',
      offlineHint: 'Kijk of je Couch-server aan staat en op hetzelfde netwerk zit.',
      retry: 'Opnieuw proberen',
      changeAddress: 'Adres wijzigen',
    },
  };

  var setupEl = document.getElementById('setup');
  var offlineEl = document.getElementById('offline');
  var inputEl = document.getElementById('server-input');
  var errorEl = document.getElementById('setup-error');
  var btnConnect = document.getElementById('btn-connect');
  var btnCancel = document.getElementById('btn-cancel');
  var btnRetry = document.getElementById('btn-retry');
  var btnChange = document.getElementById('btn-change');
  var cachedCssEl = document.getElementById('shell-cached-css');

  var activeStrings = FALLBACK_STRINGS;
  var activeOverlay = null; // 'setup' | 'offline' | null
  var focusItems = [];
  var focusIndex = 0;
  var appStarted = false;
  var loadSeq = 0;
  var activeTimer = null;
  var lastAttemptRaw = '';
  var attachedPlayer = null;

  // -------------------------------------------------------------------------
  // Device info: window.CouchShell.about()
  // -------------------------------------------------------------------------
  function readAbout() {
    var model = '';
    try {
      if (root.webapis && root.webapis.productinfo) {
        if (typeof root.webapis.productinfo.getRealModel === 'function') {
          model = String(root.webapis.productinfo.getRealModel() || '');
        }
        if (!model && typeof root.webapis.productinfo.getModel === 'function') {
          model = String(root.webapis.productinfo.getModel() || '');
        }
      }
    } catch (e) { /* non-Tizen browser */ }

    var tizenVersion = '';
    try {
      if (root.tizen && root.tizen.systeminfo &&
          typeof root.tizen.systeminfo.getCapability === 'function') {
        tizenVersion = String(root.tizen.systeminfo.getCapability('http://tizen.org/feature/platform.version') || '');
      }
    } catch (e) { /* non-Tizen browser */ }
    if (!tizenVersion && root.navigator && root.navigator.userAgent) {
      var m = String(root.navigator.userAgent).match(/Tizen\s+(\d+(?:\.\d+)?)/i);
      if (m) tizenVersion = m[1];
    }

    var pkgVersion = PACKAGE_VERSION;
    try {
      if (root.tizen && root.tizen.application &&
          typeof root.tizen.application.getCurrentApplication === 'function') {
        var app = root.tizen.application.getCurrentApplication();
        if (app && app.appInfo && app.appInfo.version) {
          pkgVersion = String(app.appInfo.version);
        }
      }
    } catch (e) { /* keep manifest constant */ }

    return {
      platform: 'tizen',
      model: model,
      tizen: tizenVersion,
      package_version: pkgVersion,
    };
  }

  // -------------------------------------------------------------------------
  // Last-working-version offline cache (server always wins when online)
  // -------------------------------------------------------------------------
  function pickLanguage(map) {
    var list = (root.navigator && root.navigator.languages && root.navigator.languages.length)
      ? root.navigator.languages
      : [(root.navigator && root.navigator.language) || 'en'];
    for (var i = 0; i < list.length; i++) {
      var base = String(list[i] || '').split('-')[0].toLowerCase();
      if (map[base]) return base;
    }
    return 'en';
  }

  function t(key) {
    var lang = pickLanguage(activeStrings);
    return (activeStrings[lang] && activeStrings[lang][key]) ||
      (activeStrings.en && activeStrings.en[key]) ||
      (FALLBACK_STRINGS.en && FALLBACK_STRINGS.en[key]) ||
      key;
  }

  function applyCopy() {
    var lang = pickLanguage(activeStrings);
    if (document.documentElement) document.documentElement.setAttribute('lang', lang);
    document.getElementById('setup-title').textContent = t('setupTitle');
    document.getElementById('setup-hint').textContent = t('setupHint');
    btnConnect.textContent = t('connect');
    btnCancel.textContent = t('cancel');
    document.getElementById('offline-title').textContent = t('offlineTitle');
    document.getElementById('offline-hint').textContent = t('offlineHint');
    btnRetry.textContent = t('retry');
    btnChange.textContent = t('changeAddress');
  }

  function applyOfflinePayload(payload) {
    if (!payload || typeof payload !== 'object') return;
    if (payload.strings && typeof payload.strings === 'object') {
      activeStrings = payload.strings;
      applyCopy();
    }
    if (typeof payload.css === 'string' && cachedCssEl) {
      cachedCssEl.textContent = payload.css;
    }
  }

  function loadCachedOffline() {
    try {
      var raw = localStorage.getItem(OFFLINE_CACHE_KEY);
      if (!raw) return;
      applyOfflinePayload(JSON.parse(raw));
    } catch (e) { /* keep built-in fallback */ }
  }

  function cacheOffline(payload) {
    if (!payload || typeof payload !== 'object') return;
    applyOfflinePayload(payload);
    try {
      localStorage.setItem(OFFLINE_CACHE_KEY, JSON.stringify({
        strings: payload.strings || null,
        css: typeof payload.css === 'string' ? payload.css : '',
      }));
    } catch (e) { /* ignore quota errors */ }
  }

  // -------------------------------------------------------------------------
  // Server address storage & parsing
  // -------------------------------------------------------------------------
  function readSavedUrl() {
    try { return localStorage.getItem(STORAGE_KEY) || ''; } catch (e) { return ''; }
  }

  function fallbackUrl() {
    return readSavedUrl() || DEFAULT_SERVER_URL;
  }

  function saveUrl(url) {
    try { localStorage.setItem(STORAGE_KEY, url); } catch (e) { /* ignore */ }
  }

  function readAndClearPending() {
    try {
      var val = sessionStorage.getItem(PENDING_KEY) || '';
      sessionStorage.removeItem(PENDING_KEY);
      return val;
    } catch (e) { return ''; }
  }

  function stripBaseHref(parsed) {
    return parsed.origin + (parsed.pathname || '').replace(/\/+$/, '');
  }

  var HOME_SUFFIXES = ['.local', '.lan', '.home', '.internal', '.home.arpa'];

  function isValidHostname(host) {
    if (!host) return false;
    if (host.charAt(0) === '.') return false;
    if (host.indexOf('..') !== -1) return false;
    if (host.charAt(host.length - 1) === '.') {
      var withoutDot = host.slice(0, -1);
      if (!withoutDot || withoutDot.charAt(withoutDot.length - 1) === '.') return false;
    }
    return true;
  }

  function extractRawHost(bare) {
    var authority = bare.split(/[/?#]/)[0];
    var at = authority.lastIndexOf('@');
    if (at !== -1) authority = authority.slice(at + 1);
    if (!authority) return '';
    if (authority.charAt(0) === '[') {
      var close = authority.indexOf(']');
      return close !== -1 ? authority.slice(0, close + 1) : '';
    }
    var colon = authority.indexOf(':');
    return colon !== -1 ? authority.slice(0, colon) : authority;
  }

  function parseIpv4Home(host) {
    var parts = host.split('.');
    if (parts.length !== 4) return null;
    var nums = [];
    for (var i = 0; i < 4; i++) {
      if (!/^(?:0|[1-9][0-9]{0,2})$/.test(parts[i])) return null;
      var n = parseInt(parts[i], 10);
      if (n < 0 || n > 255) return null;
      nums.push(n);
    }
    var a = nums[0];
    var b = nums[1];
    return a === 10 ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) ||
      (a === 169 && b === 254) ||
      a === 127 ||
      (a === 100 && b >= 64 && b <= 127);
  }

  function isHomeIpv6(inner) {
    if (!inner) return false;
    var halves = inner.split('::');
    if (halves.length > 2) return false;
    var left = halves[0] ? halves[0].split(':') : [];
    var right = (halves.length === 2 && halves[1]) ? halves[1].split(':') : [];
    if (halves.length === 1) {
      if (left.length !== 8) return false;
    } else if (left.length + right.length >= 8) {
      return false;
    }
    var groups = [];
    var i;
    for (i = 0; i < left.length; i++) {
      if (!/^[0-9a-f]{1,4}$/.test(left[i])) return false;
      groups.push(parseInt(left[i], 16));
    }
    var missing = 8 - left.length - right.length;
    for (i = 0; i < missing; i++) groups.push(0);
    for (i = 0; i < right.length; i++) {
      if (!/^[0-9a-f]{1,4}$/.test(right[i])) return false;
      groups.push(parseInt(right[i], 16));
    }
    var isLoopback = groups[7] === 1;
    for (i = 0; i < 7; i++) {
      if (groups[i] !== 0) { isLoopback = false; break; }
    }
    if (isLoopback) return true;
    if ((groups[0] & 0xfe00) === 0xfc00) return true;
    if ((groups[0] & 0xffc0) === 0xfe80) return true;
    return false;
  }

  // Only home addresses fall back to http:// so a public name cannot be silently downgraded.
  function isHomeHost(rawHost) {
    var host = String(rawHost || '').replace(/^\s+|\s+$/g, '').toLowerCase();
    if (!host || /\s/.test(host)) return false;

    if (host.charAt(0) === '[') {
      if (host.charAt(host.length - 1) !== ']') return false;
      return isHomeIpv6(host.slice(1, -1));
    }
    if (host.indexOf(':') !== -1) {
      return isHomeIpv6(host);
    }

    var v4 = parseIpv4Home(host);
    if (v4 !== null) return v4;

    var name = host.charAt(host.length - 1) === '.' ? host.slice(0, -1) : host;
    if (!name || name.charAt(0) === '.' || name.charAt(name.length - 1) === '.' || name.indexOf('..') !== -1) {
      return false;
    }

    if (name.indexOf('.') === -1) {
      if (/^[0-9]+$/.test(name) || /^0x[0-9a-f]+$/.test(name)) return false;
      return true;
    }

    for (var i = 0; i < HOME_SUFFIXES.length; i++) {
      var suffix = HOME_SUFFIXES[i];
      if (name.length > suffix.length && name.slice(name.length - suffix.length) === suffix) {
        return true;
      }
    }
    return false;
  }

  function parseAddressCandidates(raw) {
    var trimmed = String(raw || '').replace(/^\s+|\s+$/g, '');
    if (!trimmed || /\s/.test(trimmed)) return null;

    if (/^https?:\/\//i.test(trimmed)) {
      try {
        var parsed = new URL(trimmed);
        if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
        if (!isValidHostname(parsed.hostname)) return null;
        var typed = stripBaseHref(parsed);
        // A public server sends http:// on to https:// anyway, and what the app asks cannot follow it there.
        return parsed.protocol === 'http:' && !parsed.port ? ['https' + typed.slice(4), typed] : [typed];
      } catch (e) { return null; }
    }

    if (trimmed.indexOf('://') !== -1) return null;
    if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed) &&
        !/^[^:/?#]+:\d+(?:\/.*)?$/i.test(trimmed) &&
        !/^\[[0-9a-f:]+\](?::\d+)?(?:\/.*)?$/i.test(trimmed)) {
      return null;
    }

    try {
      var rawHost = extractRawHost(trimmed);
      if (!isValidHostname(rawHost)) return null;
      var httpsUrl = new URL('https://' + trimmed);
      if (!isValidHostname(httpsUrl.hostname)) return null;
      if (isHomeHost(rawHost)) {
        var httpUrl = new URL('http://' + trimmed);
        return [stripBaseHref(httpsUrl), stripBaseHref(httpUrl)];
      }
      return [stripBaseHref(httpsUrl)];
    } catch (e) { return null; }
  }

  function buildCouchQuery() {
    var raw = (root.location && root.location.search) ? String(root.location.search) : '';
    var hasView = /(?:^|[?&])view=/.test(raw);
    var hasChrome = /(?:^|[?&])chrome=/.test(raw);
    var extra = [];
    if (!hasView) extra.push('view=tv');
    if (!hasChrome) extra.push('chrome=0');
    if (!extra.length) return raw;
    return raw ? (raw + '&' + extra.join('&')) : ('?' + extra.join('&'));
  }

  // -------------------------------------------------------------------------
  // Overlay focus & exit
  // -------------------------------------------------------------------------
  function stopPlayerIfAny() {
    if (attachedPlayer && typeof attachedPlayer.stop === 'function') {
      try { attachedPlayer.stop(); } catch (e) { /* ignore */ }
    }
  }

  function exitApp() {
    stopPlayerIfAny();
    try {
      if (root.tizen && root.tizen.application) {
        root.tizen.application.getCurrentApplication().exit();
        return;
      }
    } catch (e) { /* browser preview */ }
    if (fallbackUrl() || lastAttemptRaw) showSetup(Boolean(fallbackUrl()));
  }

  function setFocus(index) {
    if (!focusItems.length) return;
    focusIndex = Math.max(0, Math.min(focusItems.length - 1, index));
    for (var i = 0; i < focusItems.length; i++) {
      focusItems[i].classList.toggle('shell-focus', i === focusIndex);
    }
    var target = focusItems[focusIndex];
    if (target !== inputEl && document.activeElement === inputEl) inputEl.blur();
    if (target && typeof target.focus === 'function') target.focus();
  }

  function showSetup(allowCancel) {
    stopPlayerIfAny();
    loadSeq += 1;
    clearTimeout(activeTimer);
    activeOverlay = 'setup';
    offlineEl.hidden = true;
    setupEl.hidden = false;
    errorEl.textContent = '';
    inputEl.value = lastAttemptRaw || fallbackUrl();
    btnCancel.hidden = !allowCancel;
    focusItems = allowCancel ? [inputEl, btnConnect, btnCancel] : [inputEl, btnConnect];
    setFocus(0);
  }

  function showOffline() {
    stopPlayerIfAny();
    clearTimeout(activeTimer);
    activeOverlay = 'offline';
    setupEl.hidden = true;
    offlineEl.hidden = false;
    focusItems = [btnRetry, btnChange];
    setFocus(0);
  }

  function hideOverlays() {
    activeOverlay = null;
    setupEl.hidden = true;
    offlineEl.hidden = true;
  }

  // -------------------------------------------------------------------------
  // Loader: server's <base>/t56/ always wins (css/app.css -> js/tizen.js -> js/app.js)
  // -------------------------------------------------------------------------
  function cleanupInjected() {
    var ids = ['couch-app-css', 'couch-tizen-js', 'couch-app-js'];
    for (var i = 0; i < ids.length; i++) {
      var el = document.getElementById(ids[i]);
      if (el && el.parentNode) el.parentNode.removeChild(el);
    }
    if (!appStarted) {
      var frame = document.getElementById('frame');
      if (frame && frame.parentNode) frame.parentNode.removeChild(frame);
      var deck = document.getElementById('deck');
      if (deck && deck.parentNode) deck.parentNode.removeChild(deck);
    }
  }

  function openAddress(rawAddress) {
    var candidates = parseAddressCandidates(rawAddress);
    if (!candidates) {
      showSetup(Boolean(fallbackUrl()));
      errorEl.textContent = t('badAddress');
      setFocus(0);
      return;
    }

    lastAttemptRaw = String(rawAddress || '').replace(/^\s+|\s+$/g, '');
    if (appStarted) {
      try { sessionStorage.setItem(PENDING_KEY, lastAttemptRaw); } catch (e) { /* ignore */ }
      root.location.reload();
      return;
    }

    var seq = ++loadSeq;
    var deadline = Date.now() + START_TIMEOUT_MS;
    hideOverlays();

    function tryCandidate(index) {
      if (seq !== loadSeq) return;
      cleanupInjected();
      if (index >= candidates.length) {
        showOffline();
        return;
      }

      var base = candidates[index];
      var remaining = deadline - Date.now();
      if (remaining <= 0) {
        showOffline();
        return;
      }

      var hasNext = index + 1 < candidates.length;
      var sliceMs = hasNext ? Math.min(remaining, HTTPS_FIRST_SLICE_MS) : remaining;
      var settled = false;
      var bust = '?t=' + Date.now();

      function failCandidate() {
        if (settled || seq !== loadSeq) return;
        settled = true;
        clearTimeout(activeTimer);
        cleanupInjected();
        tryCandidate(index + 1);
      }

      function injectAppScript() {
        if (settled || seq !== loadSeq) return;
        var appScript = document.createElement('script');
        appScript.id = 'couch-app-js';
        appScript.src = base + '/t56/js/app.js' + bust;
        appScript.onerror = failCandidate;
        document.head.appendChild(appScript);
      }

      root.COUCH_BASE = base;
      root.COUCH_QUERY = buildCouchQuery();
      root.__couchAppStarted = function () {
        if (settled || seq !== loadSeq) return;
        settled = true;
        clearTimeout(activeTimer);
        appStarted = true;
        saveUrl(base);
        lastAttemptRaw = base;
        hideOverlays();
      };

      activeTimer = setTimeout(failCandidate, sliceMs);

      var link = document.createElement('link');
      link.id = 'couch-app-css';
      link.rel = 'stylesheet';
      link.href = base + '/t56/css/app.css' + bust;
      link.onerror = failCandidate;
      link.onload = function () {
        if (settled || seq !== loadSeq) return;
        // Load server-hosted Tizen runtime first so AVPlay/abilities/remote/offline words update live.
        var tzScript = document.createElement('script');
        tzScript.id = 'couch-tizen-js';
        tzScript.src = base + '/t56/js/tizen.js' + bust;
        tzScript.onload = injectAppScript;
        // Tolerate an older server that serves app.js without tizen.js yet.
        tzScript.onerror = injectAppScript;
        document.head.appendChild(tzScript);
      };
      document.head.appendChild(link);
    }

    tryCandidate(0);
  }

  function submitSetup() {
    var raw = inputEl.value;
    if (!parseAddressCandidates(raw)) {
      errorEl.textContent = t('badAddress');
      setFocus(0);
      return;
    }
    errorEl.textContent = '';
    openAddress(raw);
  }

  // Minimal overlay-only key handling (in-app remote keys live in server's t56/js/tizen.js).
  var OVERLAY_KEYS = { 37: 'left', 38: 'up', 39: 'right', 40: 'down', 13: 'enter', 27: 'back', 10009: 'back', 10182: 'exit' };

  document.addEventListener('keydown', function (event) {
    var action = OVERLAY_KEYS[event.keyCode];
    if (!activeOverlay) {
      if (action === 'exit') {
        event.preventDefault();
        exitApp();
      } else if (action === 'back' && !appStarted) {
        event.preventDefault();
        exitApp();
      }
      return;
    }

    event.stopPropagation();
    if (!action) return;

    var inInput = document.activeElement === inputEl;
    if (action === 'exit') {
      event.preventDefault();
      exitApp();
    } else if (action === 'back') {
      event.preventDefault();
      if (activeOverlay === 'setup' && !btnCancel.hidden) {
        if (appStarted) hideOverlays();
        else openAddress(fallbackUrl());
      } else {
        exitApp();
      }
    } else if (action === 'down') {
      event.preventDefault();
      if (activeOverlay === 'setup' && focusIndex === 0) setFocus(1);
    } else if (action === 'up') {
      event.preventDefault();
      if (activeOverlay === 'setup' && focusIndex > 0) setFocus(0);
    } else if (action === 'left' && !inInput) {
      event.preventDefault();
      setFocus(focusIndex - 1);
    } else if (action === 'right' && !inInput) {
      event.preventDefault();
      setFocus(focusIndex + 1);
    } else if (action === 'enter') {
      event.preventDefault();
      if (inInput) {
        setFocus(1);
        submitSetup();
      } else if (focusItems[focusIndex]) {
        focusItems[focusIndex].click();
      }
    }
  });

  document.addEventListener('keyup', function (event) {
    if (activeOverlay) event.stopPropagation();
  });

  inputEl.addEventListener('input', function () { errorEl.textContent = ''; });
  btnConnect.addEventListener('click', submitSetup);
  btnCancel.addEventListener('click', function () {
    if (appStarted) { hideOverlays(); return; }
    var target = fallbackUrl();
    if (target) openAddress(target);
  });
  btnRetry.addEventListener('click', function () {
    var target = lastAttemptRaw || fallbackUrl();
    if (target) openAddress(target);
    else showSetup(false);
  });
  btnChange.addEventListener('click', function () {
    showSetup(Boolean(fallbackUrl()));
  });

  // Public thin-shell interface used by both Couch and server-served t56/js/tizen.js.
  root.CouchShell = {
    about: readAbout,
    cacheOffline: cacheOffline,
    openServerSettings: function () { showSetup(Boolean(fallbackUrl())); },
    showOffline: showOffline,
    exit: exitApp,
    serverUrl: readSavedUrl,
    isOverlayActive: function () { return Boolean(activeOverlay); },
    parseAddressCandidates: parseAddressCandidates,
    _attachPlayer: function (p) { attachedPlayer = p; },
  };

  // Boot: apply last working cached offline copy if available, then load fresh from server.
  applyCopy();
  loadCachedOffline();
  var initial = readAndClearPending() || fallbackUrl();
  if (initial) openAddress(initial);
  else showSetup(false);
})(window);
