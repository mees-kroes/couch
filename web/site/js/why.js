// Diagnostic page at #/why (for the owner, never in any menu): shows GET /api/why?profile=.
import { button, el } from './dom.js';
import { tr } from './language.js';
import { source } from './source.js';
import { store } from './store.js';

const SEEN_KEY = 'couch-why-seen';
let seenMemory = false;

export function hasSeenWhy() {
  if (seenMemory) return true;
  try { return localStorage.getItem(SEEN_KEY) === '1'; } catch { return false; }
}

export function markSeenWhy() {
  seenMemory = true;
  try { localStorage.setItem(SEEN_KEY, '1'); } catch { /* ignore */ }
}

export function clearSeenWhy() {
  seenMemory = false;
  try { localStorage.removeItem?.(SEEN_KEY); } catch { /* ignore */ }
}

const fmtVal = (v) => {
  if (v === null || v === undefined) return '—';
  if (typeof v === 'number') return Number.isInteger(v) ? String(v) : v.toFixed(3).replace(/0+$/, '').replace(/\.$/, '');
  if (typeof v === 'boolean') return v ? 'yes' : 'no';
  if (typeof v === 'string') return v;
  return null;
};

function nameOf(id, titlesMap) {
  if (!id) return '';
  const fromMap = titlesMap && typeof titlesMap === 'object' ? titlesMap[id] : null;
  if (fromMap && typeof fromMap === 'object' && fromMap.name) return `${fromMap.name} (${id})`;
  if (typeof fromMap === 'string') return `${fromMap} (${id})`;
  const known = source.title(id);
  return known?.name ? `${known.name} (${id})` : String(id);
}

function renderValue(value, titlesMap, targetId, depth = 0) {
  const scalar = fmtVal(value);
  if (scalar !== null) return el('span', { class: 'why-val' }, scalar);
  if (depth > 5) return el('code', { class: 'why-code' }, JSON.stringify(value));
  if (Array.isArray(value)) {
    if (!value.length) return el('span', { class: 'why-muted' }, '[]');
    if (value.every((v) => fmtVal(v) !== null)) {
      return el('span', { class: 'why-val' }, value.map((v) => (typeof v === 'string' && titlesMap?.[v] ? nameOf(v, titlesMap) : fmtVal(v))).join(', '));
    }
    return el('ul', { class: 'why-list' }, value.map((item) => {
      const itemId = item && typeof item === 'object' ? (item.id ?? item.title_id ?? null) : null;
      return el('li', {
        class: `why-item${targetId && itemId === targetId ? ' is-why-target' : ''}`,
        'data-why': itemId,
      }, renderValue(item, titlesMap, targetId, depth + 1));
    }));
  }
  const entries = Object.entries(value);
  if (!entries.length) return el('span', { class: 'why-muted' }, '{}');
  return el('dl', { class: 'why-kv' }, entries.flatMap(([k, v]) => [
    el('dt', {}, k),
    el('dd', {}, renderValue(v, titlesMap, targetId, depth + 1)),
  ]));
}

function renderParts(parts) {
  if (!parts || typeof parts !== 'object') return fmtVal(parts) ?? '';
  if (Array.isArray(parts)) {
    return parts.map((p) => (typeof p === 'object' ? Object.entries(p).map(([k, v]) => `${k}: ${fmtVal(v) ?? JSON.stringify(v)}`).join(' ') : fmtVal(p))).join(' · ');
  }
  return Object.entries(parts).map(([k, v]) => `${k}=${fmtVal(v) ?? JSON.stringify(v)}`).join(' · ');
}

function renderSeeds(seeds, titlesMap) {
  if (!seeds) return '—';
  if (Array.isArray(seeds)) {
    if (!seeds.length) return '—';
    return seeds.map((s) => {
      if (typeof s === 'string') return nameOf(s, titlesMap);
      if (s && typeof s === 'object') {
        const label = s.name || (s.id ? nameOf(s.id, titlesMap) : JSON.stringify(s));
        const extra = s.weight != null ? ` (${fmtVal(s.weight)})` : s.score != null ? ` (${fmtVal(s.score)})` : '';
        return `${label}${extra}`;
      }
      return String(s);
    }).join(', ');
  }
  if (typeof seeds === 'object') {
    return Object.entries(seeds).map(([k, v]) => `${nameOf(k, titlesMap)}: ${fmtVal(v) ?? JSON.stringify(v)}`).join(', ');
  }
  return String(seeds);
}

function renderRowSection(row, titlesMap, targetId) {
  const rowTitle = row.name && typeof row.name === 'object'
    ? [row.name.key, row.name.values ? JSON.stringify(row.name.values) : ''].filter(Boolean).join(' ')
    : (row.name || row.key || row.id || 'row');
  const items = Array.isArray(row.titles) ? row.titles : Array.isArray(row.items) ? row.items : [];
  const leftOut = Array.isArray(row.left_out) ? row.left_out
    : Array.isArray(row.excluded) ? row.excluded
      : Array.isArray(row.dropped) ? row.dropped
        : Array.isArray(row.filtered) ? row.filtered : [];

  const body = [];
  if (items.length) {
    const table = el('table', { class: 'why-table' },
      el('thead', {}, el('tr', {}, el('th', {}, 'Title'), el('th', {}, 'Score'), el('th', {}, 'Parts'), el('th', {}, 'Seeds'))),
      el('tbody', {}, items.map((entry) => {
        const obj = entry && typeof entry === 'object' ? entry : { id: String(entry) };
        const id = obj.id ?? obj.title_id ?? null;
        const label = obj.name ? (id ? `${obj.name} (${id})` : obj.name) : nameOf(id, titlesMap);
        const isTarget = Boolean(targetId && id === targetId);
        const knownKeys = new Set(['id', 'title_id', 'name', 'score', 'parts', 'seeds']);
        const extras = Object.entries(obj).filter(([k]) => !knownKeys.has(k));
        return el('tr', { class: isTarget ? 'is-why-target' : null, 'data-why': id },
          el('td', {}, label || '—', extras.length ? el('div', { class: 'why-extra' }, extras.map(([k, v]) => `${k}: ${fmtVal(v) ?? JSON.stringify(v)}`).join(' · ')) : null),
          el('td', { class: 'why-num' }, fmtVal(obj.score) ?? '—'),
          el('td', {}, renderParts(obj.parts) || '—'),
          el('td', {}, renderSeeds(obj.seeds, titlesMap)));
      })));
    body.push(table);
  }
  if (leftOut.length) {
    body.push(el('h3', { class: 'why-sub' }, `Left out (${leftOut.length})`));
    body.push(el('ul', { class: 'why-list' }, leftOut.map((entry) => {
      const obj = entry && typeof entry === 'object' ? entry : { id: String(entry) };
      const id = obj.id ?? obj.title_id ?? null;
      const label = obj.name ? (id ? `${obj.name} (${id})` : obj.name) : nameOf(id, titlesMap);
      const reason = obj.reason ?? obj.why ?? '';
      return el('li', { class: `why-item${targetId && id === targetId ? ' is-why-target' : ''}`, 'data-why': id },
        el('strong', {}, label || '—'),
        reason ? el('span', { class: 'why-muted' }, ` — ${fmtVal(reason) ?? JSON.stringify(reason)}`) : null);
    })));
  }
  const knownRowKeys = new Set(['id', 'key', 'name', 'titles', 'items', 'left_out', 'excluded', 'dropped', 'filtered']);
  for (const [k, v] of Object.entries(row)) {
    if (knownRowKeys.has(k)) continue;
    body.push(el('div', { class: 'why-extra-block' }, el('strong', {}, `${k}: `), renderValue(v, titlesMap, targetId, 1)));
  }
  return el('section', { class: 'why-section' },
    el('h2', {}, `${rowTitle}${row.id && row.id !== rowTitle ? ` (${row.id})` : ''}`),
    body);
}

export function renderWhyPayload(container, data, targetId) {
  container.replaceChildren();
  if (!data || typeof data !== 'object') {
    container.append(el('p', { class: 'why-muted' }, tr('why.unavailable')));
    return null;
  }
  const titlesMap = data.titles && typeof data.titles === 'object' ? data.titles : null;
  const handled = new Set(['titles']);

  const countKeys = ['counts', 'counted', 'signals', 'weights', 'taste', 'watched'];
  for (const k of countKeys) {
    if (data[k] === undefined) continue;
    handled.add(k);
    container.append(el('section', { class: 'why-section' }, el('h2', {}, k), renderValue(data[k], titlesMap, targetId)));
  }

  const dropKeys = ['not_counted', 'ignored', 'excluded', 'dropped', 'skipped'];
  for (const k of dropKeys) {
    if (data[k] === undefined) continue;
    handled.add(k);
    container.append(el('section', { class: 'why-section' }, el('h2', {}, k), renderValue(data[k], titlesMap, targetId)));
  }

  if (data.rows !== undefined) {
    handled.add('rows');
    const rows = Array.isArray(data.rows)
      ? data.rows
      : (data.rows && typeof data.rows === 'object' ? Object.entries(data.rows).map(([id, r]) => ({ id, ...(r && typeof r === 'object' ? r : { items: r }) })) : []);
    for (const row of rows) {
      if (row && typeof row === 'object') container.append(renderRowSection(row, titlesMap, targetId));
    }
  }

  for (const [k, v] of Object.entries(data)) {
    if (handled.has(k)) continue;
    container.append(el('section', { class: 'why-section' }, el('h2', {}, k), renderValue(v, titlesMap, targetId)));
  }

  const hit = targetId ? [...container.querySelectorAll('[data-why]')].find((n) => n.dataset.why === targetId) : null;
  if (hit && hit.scrollIntoView) hit.scrollIntoView({ block: 'center' });
  return hit;
}

export function buildWhyPage(app, route = {}) {
  markSeenWhy();
  const targetId = route.id ?? null;
  const body = el('div', { class: 'why-body' }, el('p', { class: 'why-muted' }, '…'));
  const back = button(tr('back'), 'back', { onclick: () => app.back() });
  const refresh = button(tr('why.refresh'), null, { onclick: () => load() });
  const node = el('section', { class: 'why-page' },
    el('header', { class: 'why-head' }, el('h1', {}, tr('why.title')), el('div', { class: 'why-actions' }, back, refresh)),
    body);

  let active = true;
  const load = async () => {
    const res = await source.why(store.profileId);
    if (!active) return;
    if (!res.ok) {
      body.replaceChildren(el('p', { class: 'why-muted' }, tr('why.unavailable')));
      return;
    }
    renderWhyPayload(body, res.data, targetId);
  };
  load();
  return { node, buttons: [back, refresh], stop: () => { active = false; } };
}
