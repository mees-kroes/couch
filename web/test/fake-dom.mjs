// A very small stand-in for the browser, enough to run the views in Node. It lays nothing out.
import assert from 'node:assert/strict';
import { inspect } from 'node:util';

// Two different elements: assert writes out both with everything that hangs on them, and then looks for the difference
// line by line. That once took 18 GB of memory. Here it only says which two they are.
const short = (x) => (x instanceof Node ? `<${x.tagName.toLowerCase()} class="${x.className}">` : inspect(x, { depth: 0, maxStringLength: 200, breakLength: Infinity }));
const isThing = (x) => x !== null && (typeof x === 'object' || typeof x === 'function');
for (const [name, wanted] of [['equal', true], ['strictEqual', true], ['notEqual', false], ['notStrictEqual', false], ['deepEqual', true], ['deepStrictEqual', true]]) {
  const real = assert[name];
  assert[name] = (a, b, message) => {
    const isOnlyLooked = name.startsWith('deep') ? a instanceof Node || b instanceof Node : isThing(a) || isThing(b);
    if (!isOnlyLooked) { real(a, b, message); return; }
    if (Object.is(a, b) !== wanted) throw new assert.AssertionError({ message: `${message ? `${message}: ` : ''}${short(a)} ${wanted ? 'is not' : 'is'} ${short(b)}`, operator: name });
  };
}

class ClassList {
  constructor(node) { this.node = node; }
  get list() { return this.node.className.split(/\s+/).filter(Boolean); }
  contains(c) { return this.list.includes(c); }
  add(...cs) { for (const c of cs) this.toggle(c, true); }
  remove(...cs) { for (const c of cs) this.toggle(c, false); }
  toggle(c, on = !this.contains(c)) { this.node.className = [...this.list.filter((x) => x !== c), ...(on ? [c] : [])].join(' '); }
}

class Node {
  constructor(tag) {
    Object.assign(this, { tagName: tag.toUpperCase(), attributes: {}, childNodes: [], parentNode: null, handlers: {}, className: '', dataset: {}, value: '', scrollLeft: 0, scrollTop: 0, offsetParent: {}, offsetLeft: 0, offsetTop: 0, offsetWidth: 0, clientWidth: 100, clientHeight: 100, scrollWidth: 100 });
    this.style = { setProperty() {} };
    this.classList = new ClassList(this);
  }

  get children() { return this.childNodes.filter((c) => c instanceof Node); }
  get firstChild() { return this.childNodes[0] ?? null; }
  get firstElementChild() { return this.children[0] ?? null; }
  get textContent() { return this.childNodes.map((c) => (c instanceof Node ? c.textContent : c)).join(''); }
  set textContent(text) { this.replaceChildren(String(text)); }
  get contentWindow() { return null; }
  get isConnected() { return this === document.body || Boolean(this.parentNode?.isConnected); }
  set src(v) { this.setAttribute('src', v); }
  get src() { return this.attributes.src; }
  get hidden() { return 'hidden' in this.attributes; }
  set hidden(v) { if (v) this.attributes.hidden = ''; else delete this.attributes.hidden; }

  setAttribute(k, v) {
    if (k === 'class') this.className = v;
    else if (k.startsWith('data-')) this.dataset[k.slice(5)] = v;
    else this.attributes[k] = String(v);
    if (k === 'id') this.id = v;
  }
  removeAttribute(k) { delete this.attributes[k]; }
  hasAttribute(k) { return k in this.attributes; }
  getAttribute(k) { return this.attributes[k] ?? null; }

  adopt(child) {
    if (child === undefined || child === null || child === false) throw new Error(`bad child in ${this.className}`);
    if (child instanceof Node) { child.remove(); child.parentNode = this; return child; }
    return String(child);
  }
  append(...kids) { for (const k of kids) this.childNodes.push(this.adopt(k)); }
  prepend(...kids) { this.childNodes.unshift(...kids.map((k) => this.adopt(k))); }
  before(node) {
    const { parentNode } = this;
    const kid = parentNode.adopt(node);
    parentNode.childNodes.splice(parentNode.childNodes.indexOf(this), 0, kid);
  }
  after(node) {
    const { parentNode } = this;
    const kid = parentNode.adopt(node);
    parentNode.childNodes.splice(parentNode.childNodes.indexOf(this) + 1, 0, kid);
  }
  replaceWith(node) {
    const { parentNode } = this;
    if (!parentNode) return;
    const idx = parentNode.childNodes.indexOf(this);
    const kid = parentNode.adopt(node);
    this.parentNode = null;
    parentNode.childNodes.splice(idx, 1, kid);
  }
  replaceChildren(...kids) {
    for (const c of this.children) c.parentNode = null;
    this.childNodes = [];
    this.append(...kids);
  }
  remove() {
    if (!this.parentNode) return;
    this.parentNode.childNodes = this.parentNode.childNodes.filter((c) => c !== this);
    this.parentNode = null;
  }
  contains(other) { return this === other || this.children.some((c) => c.contains(other)); }

  matches(selector) {
    return selector.split(',').some((part) => {
      const [, tag, rest] = part.trim().match(/^((?:[a-z][a-z0-9]*)?)(.*)$/);
      if (tag && tag.toUpperCase() !== this.tagName) return false;
      return (rest.match(/[.#][\w-]+|\[[\w-]+\]/g) ?? []).every((t) => (
        t[0] === '.' ? this.classList.contains(t.slice(1)) : t[0] === '#' ? this.id === t.slice(1) : t.slice(1, -1).replace('data-', '') in this.dataset));
    });
  }
  closest(selector) { return this.matches(selector) ? this : this.parentNode?.closest?.(selector) ?? null; }
  querySelectorAll(selector) { return this.children.flatMap((c) => [...(c.matches(selector) ? [c] : []), ...c.querySelectorAll(selector)]); }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }

  addEventListener(type, fn, capture = false) { (this.handlers[type] ??= []).push({ fn, capture: capture === true }); }
  removeEventListener(type, fn, capture = false) {
    const list = this.handlers[type];
    if (!list) return;
    this.handlers[type] = list.filter((h) => !(h.fn === fn && h.capture === (capture === true)));
  }
  fire(type, event = {}) {
    let stopped = false;
    let immediate = false;
    const e = {
      type,
      target: this,
      preventDefault() {},
      stopPropagation() { stopped = true; },
      stopImmediatePropagation() { stopped = true; immediate = true; },
      ...event,
    };
    const path = [];
    for (let n = this; n; n = n.parentNode) path.push(n);
    for (const n of [...path].reverse()) {
      for (const h of [...(n.handlers[type] ?? [])]) {
        if (h.capture) { h.fn(e); if (immediate) return; }
      }
      if (stopped) return;
    }
    for (const n of path) {
      for (const h of [...(n.handlers[type] ?? [])]) {
        if (!h.capture) { h.fn(e); if (immediate) return; }
      }
      if (stopped) return;
    }
  }
  load() {}
  play() { return Promise.resolve(); }
  pause() {}
  canPlayType() { return ''; }
  click() { this.fire('click'); }
  focus() { document.activeElement = this; this.handlers.focus?.forEach((h) => h.fn({ target: this })); }
  blur() { document.activeElement = document.body; }
  // What moves is only written down. A test can set playState to 'finished'.
  animate(frames, options) {
    const animation = { target: this, frames, options, playState: 'running', cancel() { this.playState = 'idle'; }, pause() { this.playState = 'paused'; } };
    (document.animations ??= []).push(animation);
    return animation;
  }
  scrollTo(x, y) { this.scrollTop = typeof x === 'object' ? x.top : y; }
  scrollBy() {}
  getBoundingClientRect() { return { left: 0, top: 0, width: 0, height: 0 }; }
  async decode() {}
}

export function install({ url = 'http://127.0.0.1/', session = null, sessionEntries = null, language = 'en-US', couchBase = undefined, couchPlayer = undefined } = {}) {
  Object.defineProperty(globalThis, 'navigator', { value: { language, languages: [language] }, configurable: true });
  const globals = {};
  const make = (tag) => new Node(tag);
  const html = make('html');
  const body = make('body');
  html.append(body);
  globals.document = Object.assign(make('document'), { documentElement: html, body, activeElement: body, visibilityState: 'visible', createElement: make, createElementNS: (ns, tag) => make(tag) });
  globalThis.document = globals.document;
  document.append(html);
  const frame = make('div');
  frame.setAttribute('id', 'frame');
  body.append(frame);
  const screen = make('div');
  screen.setAttribute('id', 'screen');
  frame.append(screen);

  const windowNode = make('window');
  const stored = new Map(session ? [['couch-preview-session', JSON.stringify(session)]] : []);
  const sessionStored = sessionEntries instanceof Map ? sessionEntries : new Map(sessionEntries ?? []);
  Object.assign(globalThis, {
    COUCH_BASE: couchBase,
    CouchPlayer: couchPlayer,
    location: new URL(url),
    history: { state: null, pushState() {}, replaceState() {} },
    localStorage: {
      getItem: (k) => stored.get(k) ?? null,
      setItem: (k, v) => stored.set(k, String(v)),
      removeItem: (k) => stored.delete(k),
      key: (i) => [...stored.keys()][i] ?? null,
      get length() { return stored.size; },
    },
    sessionStorage: {
      getItem: (k) => sessionStored.get(k) ?? null,
      setItem: (k, v) => sessionStored.set(k, String(v)),
      removeItem: (k) => sessionStored.delete(k),
      key: (i) => [...sessionStored.keys()][i] ?? null,
      get length() { return sessionStored.size; },
    },
    matchMedia: () => ({ matches: false }),
    getComputedStyle: () => ({ opacity: '1', transform: 'none' }),
    innerWidth: 1920,
    innerHeight: 1080,
    addEventListener: (type, fn, capture) => windowNode.addEventListener(type, fn, capture),
    removeEventListener: (type, fn, capture) => windowNode.removeEventListener(type, fn, capture),
    focus: () => {},
    requestAnimationFrame: (fn) => setTimeout(fn, 0),
    IntersectionObserver: class {
      constructor(fn) { this.fn = fn; this.targets = new Set(); }
      observe(el) { this.targets.add(el); this.looks = (this.looks ?? 0) + 1; document.watcher = this; (document.watchers ??= new Set()).add(this); }
      unobserve(el) { this.targets.delete(el); }
      disconnect() { this.targets.clear(); if (document.watcher === this) document.watcher = null; document.watchers?.delete(this); }
    },
  });
  let stamp = 0;
  return {
    screen,
    get leave() { return document.querySelector('#leave'); },
    stored,
    sessionStored,
    window: windowNode,
    // One press of a key: down and up again.
    press: (...keys) => {
      for (const key of keys) {
        windowNode.fire('keydown', { key, target: document.activeElement, timeStamp: (stamp += 1000) });
        windowNode.fire('keyup', { key, target: document.activeElement });
      }
    },
    down: (key, more) => windowNode.fire('keydown', { key, target: document.activeElement, timeStamp: (stamp += 1000), ...more }),
    up: (key) => windowNode.fire('keyup', { key, target: document.activeElement }),
  };
}
