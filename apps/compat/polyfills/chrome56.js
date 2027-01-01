/* Minimal runtime polyfills for Chromium 56 (Tizen 4.0) through Chromium 76 (Tizen 6.0).
 * Written in plain ES5 so it runs before any application code on Chromium 56+.
 */
(function () {
  // 1. globalThis (Chrome 71)
  if (typeof globalThis === 'undefined') {
    var root = typeof window !== 'undefined' ? window
      : typeof self !== 'undefined' ? self
      : typeof global !== 'undefined' ? global
      : this;
    if (root && typeof root.globalThis === 'undefined') {
      root.globalThis = root;
    }
  }

  // 2. String.prototype.padStart / padEnd (Chrome 57)
  if (!String.prototype.padStart) {
    String.prototype.padStart = function padStart(targetLength, padString) {
      var len = targetLength >> 0;
      var str = String(this);
      if (str.length >= len) return str;
      var pad = String(padString !== undefined ? padString : ' ');
      if (!pad.length) return str;
      var needed = len - str.length;
      while (pad.length < needed) pad += pad;
      return pad.slice(0, needed) + str;
    };
  }
  if (!String.prototype.padEnd) {
    String.prototype.padEnd = function padEnd(targetLength, padString) {
      var len = targetLength >> 0;
      var str = String(this);
      if (str.length >= len) return str;
      var pad = String(padString !== undefined ? padString : ' ');
      if (!pad.length) return str;
      var needed = len - str.length;
      while (pad.length < needed) pad += pad;
      return str + pad.slice(0, needed);
    };
  }

  // 3. Object.fromEntries (Chrome 73)
  if (!Object.fromEntries) {
    Object.fromEntries = function fromEntries(iterable) {
      var out = {};
      if (!iterable) return out;
      var arr = Array.isArray(iterable) ? iterable : Array.from(iterable);
      for (var i = 0; i < arr.length; i++) {
        var pair = arr[i];
        if (pair != null) out[pair[0]] = pair[1];
      }
      return out;
    };
  }

  // 4. Array.prototype.flat / flatMap (Chrome 69)
  if (!Array.prototype.flat) {
    Array.prototype.flat = function flat(depth) {
      var d = depth === undefined ? 1 : Number(depth);
      if (isNaN(d) || d <= 0) return Array.prototype.slice.call(this);
      var out = [];
      (function flatten(list, level) {
        for (var i = 0; i < list.length; i++) {
          if (!(i in list)) continue;
          var item = list[i];
          if (Array.isArray(item) && level > 0) flatten(item, level - 1);
          else out.push(item);
        }
      })(this, d);
      return out;
    };
  }
  if (!Array.prototype.flatMap) {
    Array.prototype.flatMap = function flatMap(callback, thisArg) {
      var mapped = Array.prototype.map.call(this, callback, thisArg);
      return Array.prototype.flat.call(mapped, 1);
    };
  }

  if (typeof window === 'undefined' || typeof document === 'undefined') return;

  // 5. Element / Document / DocumentFragment .replaceChildren (Chrome 86)
  function replaceChildrenPolyfill() {
    while (this.firstChild) this.removeChild(this.firstChild);
    if (arguments.length > 0) this.append.apply(this, arguments);
  }
  var containers = [
    typeof Element !== 'undefined' && Element.prototype,
    typeof Document !== 'undefined' && Document.prototype,
    typeof DocumentFragment !== 'undefined' && DocumentFragment.prototype,
  ];
  for (var c = 0; c < containers.length; c++) {
    if (containers[c] && !containers[c].replaceChildren) {
      containers[c].replaceChildren = replaceChildrenPolyfill;
    }
  }

  // 6. HTMLImageElement.prototype.decode (Chrome 64)
  if (typeof HTMLImageElement !== 'undefined' && !HTMLImageElement.prototype.decode) {
    HTMLImageElement.prototype.decode = function decode() {
      var img = this;
      return new Promise(function (resolve, reject) {
        if (!img.getAttribute('src')) { resolve(); return; }
        if (img.complete) {
          if (img.naturalWidth > 0) resolve();
          else reject(new Error('Image failed to load'));
          return;
        }
        function onLoad() { clean(); resolve(); }
        function onError() { clean(); reject(new Error('Image failed to load')); }
        function clean() {
          img.removeEventListener('load', onLoad);
          img.removeEventListener('error', onError);
        }
        img.addEventListener('load', onLoad);
        img.addEventListener('error', onError);
      });
    };
  }

  // 7. URLSearchParams record/object constructor (Chrome 61)
  if (typeof URLSearchParams === 'function') {
    var supportsRecord = false;
    try {
      supportsRecord = new URLSearchParams({ a: '1' }).get('a') === '1';
    } catch (e) {
      supportsRecord = false;
    }
    if (!supportsRecord) {
      var NativeUSP = URLSearchParams;
      window.URLSearchParams = function URLSearchParamsShim(init) {
        if (init && typeof init === 'object' && !(init instanceof NativeUSP) && !Array.isArray(init)) {
          var usp = new NativeUSP();
          var keys = Object.keys(init);
          for (var i = 0; i < keys.length; i++) {
            usp.append(keys[i], String(init[keys[i]]));
          }
          return usp;
        }
        return new NativeUSP(init);
      };
      window.URLSearchParams.prototype = NativeUSP.prototype;
    }
  }

  // 8. IntersectionObserverEntry.prototype.isIntersecting (Chrome 58)
  if (typeof IntersectionObserverEntry !== 'undefined' &&
      !('isIntersecting' in IntersectionObserverEntry.prototype)) {
    Object.defineProperty(IntersectionObserverEntry.prototype, 'isIntersecting', {
      configurable: true,
      get: function () {
        return this.intersectionRatio > 0 ||
          (this.intersectionRect && (this.intersectionRect.width > 0 || this.intersectionRect.height > 0));
      },
    });
  }

  // 9. Element.prototype.scrollTo / scrollBy (Chrome 61)
  if (typeof Element !== 'undefined') {
    if (!Element.prototype.scrollTo) {
      Element.prototype.scrollTo = function scrollTo(x, y) {
        if (typeof x === 'object' && x !== null) {
          if (typeof x.left === 'number') this.scrollLeft = x.left;
          if (typeof x.top === 'number') this.scrollTop = x.top;
        } else {
          if (typeof x === 'number') this.scrollLeft = x;
          if (typeof y === 'number') this.scrollTop = y;
        }
      };
    }
    if (!Element.prototype.scrollBy) {
      Element.prototype.scrollBy = function scrollBy(x, y) {
        if (typeof x === 'object' && x !== null) {
          if (typeof x.left === 'number') this.scrollLeft += x.left;
          if (typeof x.top === 'number') this.scrollTop += x.top;
        } else {
          if (typeof x === 'number') this.scrollLeft += x;
          if (typeof y === 'number') this.scrollTop += y;
        }
      };
    }
  }

  // 10. Unprefixed Fullscreen API shim (Chrome 71)
  if (!('fullscreenElement' in document) && 'webkitFullscreenElement' in document) {
    Object.defineProperty(document, 'fullscreenElement', {
      configurable: true,
      get: function () { return document.webkitFullscreenElement || null; },
    });
  }
  if (!document.exitFullscreen && document.webkitExitFullscreen) {
    document.exitFullscreen = function () {
      try {
        document.webkitExitFullscreen();
        return Promise.resolve();
      } catch (e) {
        return Promise.reject(e);
      }
    };
  }
  if (typeof Element !== 'undefined' && !Element.prototype.requestFullscreen && Element.prototype.webkitRequestFullscreen) {
    Element.prototype.requestFullscreen = function () {
      try {
        this.webkitRequestFullscreen();
        return Promise.resolve();
      } catch (e) {
        return Promise.reject(e);
      }
    };
  }

  // 11. HTMLElement.prototype.focus({ preventScroll: true }) (Chrome 64)
  // Chromium 56 ignores options and scrolls even overflow:hidden ancestors (like .rows-window).
  if (typeof HTMLElement !== 'undefined' && HTMLElement.prototype.focus) {
    var nativeFocus = HTMLElement.prototype.focus;
    var supportsPreventScroll = false;
    try {
      var probe = document.createElement('div');
      var opts = {};
      Object.defineProperty(opts, 'preventScroll', {
        get: function () { supportsPreventScroll = true; return true; },
      });
      nativeFocus.call(probe, opts);
    } catch (e) { /* Chrome 56 ignores options */ }
    if (!supportsPreventScroll) {
      HTMLElement.prototype.focus = function focus(options) {
        if (!options || !options.preventScroll) {
          return nativeFocus.call(this);
        }
        var saved = [];
        var p = this.parentNode;
        while (p && p.nodeType === 1) {
          saved.push([p, p.scrollLeft, p.scrollTop]);
          p = p.parentNode;
        }
        var sx = window.pageXOffset || 0;
        var sy = window.pageYOffset || 0;
        nativeFocus.call(this);
        for (var i = 0; i < saved.length; i++) {
          if (saved[i][0].scrollLeft !== saved[i][1]) saved[i][0].scrollLeft = saved[i][1];
          if (saved[i][0].scrollTop !== saved[i][2]) saved[i][0].scrollTop = saved[i][2];
        }
        if (window.pageXOffset !== sx || window.pageYOffset !== sy) {
          window.scrollTo(sx, sy);
        }
      };
    }
  }

  // 12. Chrome <89 at-target click capture-before-bubble order fix.
  // Before Chrome 89, at-target listeners fired in registration order regardless of capture=true,
  // causing tv.js wire() (capture) to fire AFTER button onclick (bubble) and steal focus or hit null grid.
  if (typeof EventTarget !== 'undefined' && typeof WeakMap !== 'undefined') {
    var captureFirstOnTarget = true;
    try {
      var evOrder = [];
      var evProbe = document.createElement('button');
      evProbe.addEventListener('click', function () { evOrder.push('b'); }, false);
      evProbe.addEventListener('click', function () { evOrder.push('c'); }, true);
      evProbe.click();
      captureFirstOnTarget = evOrder[0] === 'c';
    } catch (e) { captureFirstOnTarget = true; }

    if (!captureFirstOnTarget) {
      var origAdd = EventTarget.prototype.addEventListener;
      var origRem = EventTarget.prototype.removeEventListener;
      var clickStore = new WeakMap();

      function isCapture(options) {
        return typeof options === 'boolean' ? options : Boolean(options && options.capture);
      }

      function runList(el, list, ev, state) {
        var copy = list.slice();
        for (var i = 0; i < copy.length; i++) {
          if (state.stopped) break;
          var item = copy[i];
          if (item.once) {
            var idx = list.indexOf(item);
            if (idx >= 0) list.splice(idx, 1);
          }
          if (typeof item.fn === 'function') item.fn.call(el, ev);
          else if (item.fn && typeof item.fn.handleEvent === 'function') item.fn.handleEvent(ev);
        }
      }

      EventTarget.prototype.addEventListener = function addEventListener(type, fn, options) {
        if (type !== 'click' || !fn || !(this instanceof Element)) {
          return origAdd.call(this, type, fn, options);
        }
        var rec = clickStore.get(this);
        if (!rec) {
          var self = this;
          rec = { cap: [], bub: [] };
          rec.onCap = function (ev) {
            if (ev.eventPhase === 1) {
              runList(self, rec.cap, ev, { stopped: false });
            } else if (ev.eventPhase === 2) {
              var st = { stopped: false };
              var origStop = ev.stopImmediatePropagation;
              ev.stopImmediatePropagation = function () {
                st.stopped = true;
                return origStop.call(ev);
              };
              try {
                runList(self, rec.cap, ev, st);
                runList(self, rec.bub, ev, st);
              } finally {
                ev.stopImmediatePropagation = origStop;
              }
            }
          };
          rec.onBub = function (ev) {
            if (ev.eventPhase === 3) {
              runList(self, rec.bub, ev, { stopped: false });
            }
          };
          clickStore.set(this, rec);
          origAdd.call(this, 'click', rec.onCap, true);
          origAdd.call(this, 'click', rec.onBub, false);
        }
        var cap = isCapture(options);
        var list = cap ? rec.cap : rec.bub;
        for (var i = 0; i < list.length; i++) {
          if (list[i].fn === fn) return;
        }
        list.push({ fn: fn, once: Boolean(options && typeof options === 'object' && options.once) });
      };

      EventTarget.prototype.removeEventListener = function removeEventListener(type, fn, options) {
        if (type !== 'click' || !fn || !(this instanceof Element)) {
          return origRem.call(this, type, fn, options);
        }
        var rec = clickStore.get(this);
        if (!rec) return;
        var list = isCapture(options) ? rec.cap : rec.bub;
        for (var i = 0; i < list.length; i++) {
          if (list[i].fn === fn) { list.splice(i, 1); break; }
        }
      };
    }
  }

  // 13. Guard Element.prototype.animate for Chromium 56 SVG/WAAPI edge cases.
  function noopAnimation() {
    return {
      playState: 'finished',
      currentTime: 0,
      cancel: function () {},
      pause: function () {},
      play: function () {},
      finish: function () {},
    };
  }
  if (typeof Element !== 'undefined') {
    var nativeAnimate = Element.prototype.animate;
    Element.prototype.animate = function safeAnimate(keyframes, options) {
      if (typeof nativeAnimate !== 'function') return noopAnimation();
      try {
        var anim = nativeAnimate.call(this, keyframes, options);
        if (!anim) return noopAnimation();
        if (typeof anim.cancel !== 'function') anim.cancel = function () {};
        if (typeof anim.pause !== 'function') anim.pause = function () {};
        if (typeof anim.play !== 'function') anim.play = function () {};
        return anim;
      } catch (e) {
        return noopAnimation();
      }
    };
  }

  // 14. Packaged shell hosting (Tizen): build Couch's root DOM elements when index.html
  //     is not site/index.html, guard file:// history calls, and resolve relative image
  //     paths against COUCH_BASE / script folder.
  if (typeof history !== 'undefined') {
    ['pushState', 'replaceState'].forEach(function (fnName) {
      var orig = history[fnName];
      if (typeof orig !== 'function') return;
      history[fnName] = function () {
        try { return orig.apply(this, arguments); } catch (e) { /* file:// origin */ }
      };
    });
  }

  function ensureCouchDom() {
    if (!document.body) return;
    var frame = document.querySelector('#frame');
    if (!frame) {
      frame = document.createElement('div');
      frame.id = 'frame';
      document.body.appendChild(frame);
    }
    if (!document.querySelector('#screen')) {
      var screen = document.createElement('div');
      screen.id = 'screen';
      frame.appendChild(screen);
    }
  }
  ensureCouchDom();

  if (window.COUCH_BASE) {
    var couchOrigin = String(window.COUCH_BASE).replace(/\/+$/, '');
    var couchBase = couchOrigin + '/';
    var scriptBase = couchBase + 't56/';
    try {
      var cur = document.currentScript;
      if (cur && cur.src) {
        scriptBase = cur.src.replace(/\/js\/[^/?#]+(?:[?#].*)?$/, '/');
      }
    } catch (e) { /* keep default */ }

    var hasLocalArt = Boolean(window.__COUCH_T56_HAS_ART);
    var primaryBase = hasLocalArt ? scriptBase : couchBase;
    var fallbackBase = hasLocalArt ? couchBase : scriptBase;

    function isRootRelative(val) {
      return typeof val === 'string' && val.length > 1 && val.charAt(0) === '/' && val.charAt(1) !== '/';
    }

    function isRelativeAsset(val) {
      return typeof val === 'string' && val.length > 0 && !/^(?:[a-z][a-z0-9+.-]*:|\/\/|\/|#)/i.test(val);
    }

    function resolveAsset(val) {
      if (isRootRelative(val)) return couchOrigin + val;
      if (isRelativeAsset(val)) return primaryBase + val;
      return val;
    }

    function attachFallback(img) {
      if (primaryBase === fallbackBase || !img || img._couchFallbackBound) return;
      img._couchFallbackBound = true;
      img.addEventListener('error', function () {
        if (!img._couchRel || img._couchFallbackTried === img._couchRel) return;
        img._couchFallbackTried = img._couchRel;
        var next = fallbackBase + img._couchRel;
        if (img.getAttribute('src') !== next) {
          img._couchSkipRewrite = true;
          img.setAttribute('src', next);
          img._couchSkipRewrite = false;
        }
      });
    }

    if (typeof HTMLImageElement !== 'undefined') {
      var imgDesc = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'src');
      if (imgDesc && imgDesc.set) {
        Object.defineProperty(HTMLImageElement.prototype, 'src', {
          configurable: true,
          enumerable: imgDesc.enumerable,
          get: imgDesc.get,
          set: function (val) {
            if (!this._couchSkipRewrite && (isRelativeAsset(val) || isRootRelative(val))) {
              if (isRelativeAsset(val)) {
                this._couchRel = val;
                attachFallback(this);
              } else {
                this._couchRel = null;
              }
              return imgDesc.set.call(this, resolveAsset(val));
            }
            return imgDesc.set.call(this, val);
          },
        });
      }
    }

    if (typeof Element !== 'undefined' && Element.prototype.setAttribute) {
      var origSetAttr = Element.prototype.setAttribute;
      Element.prototype.setAttribute = function setAttribute(name, value) {
        if (!this._couchSkipRewrite && this.tagName === 'IMG' && String(name).toLowerCase() === 'src' &&
            (isRelativeAsset(value) || isRootRelative(value))) {
          if (isRelativeAsset(value)) {
            this._couchRel = value;
            attachFallback(this);
          } else {
            this._couchRel = null;
          }
          return origSetAttr.call(this, name, resolveAsset(value));
        }
        return origSetAttr.call(this, name, value);
      };
    }
  }
})();
