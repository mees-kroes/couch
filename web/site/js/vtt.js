// Pure WebVTT parser and cue sanitizer. Keeps line breaks, drops all other markup. No DOM in here.

const ENTITIES = {
  amp: '&',
  lt: '<',
  gt: '>',
  quot: '"',
  apos: "'",
  nbsp: ' ',
};

function decodeEntities(text) {
  return text.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (whole, code) => {
    const lower = code.toLowerCase();
    if (Object.prototype.hasOwnProperty.call(ENTITIES, lower)) return ENTITIES[lower];
    if (lower.startsWith('#x')) {
      const n = parseInt(lower.slice(2), 16);
      return Number.isFinite(n) && n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : whole;
    }
    if (lower.startsWith('#')) {
      const n = parseInt(lower.slice(1), 10);
      return Number.isFinite(n) && n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : whole;
    }
    return whole;
  });
}

// Keeps line breaks, strips WebVTT/HTML tags and ASS override blocks, decodes basic entities.
export function cleanCueText(raw) {
  if (!raw) return '';
  const text = String(raw)
    .replace(/\r\n?/g, '\n')
    .replace(/<br\s*\/?>/gi, '\n')
    .replace(/\{\\[^}]*\}/g, '')
    .replace(/<[^>]+>/g, '');
  const lines = decodeEntities(text)
    .split('\n')
    .map((line) => line.replace(/[ \t]+/g, ' ').trim());
  while (lines.length && !lines[0]) lines.shift();
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  return lines.join('\n');
}

function parseStamp(raw) {
  const match = String(raw).trim().match(/^(?:(\d+):)?(\d{1,2}):(\d{2})(?:[.,](\d{1,3}))?$/);
  if (!match) return null;
  const h = match[1] ? Number(match[1]) : 0;
  const m = Number(match[2]);
  const s = Number(match[3]);
  const frac = match[4] ? Number(match[4].padEnd(3, '0')) : 0;
  if (m >= 60 || s >= 60) return null;
  return h * 3600 + m * 60 + s + frac / 1000;
}

// Returns sorted [{ start, end, text }] in seconds, or null if not recognizable WebVTT.
export function parseVtt(raw) {
  if (typeof raw !== 'string') return null;
  const normalized = raw.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n');
  const trimmed = normalized.trim();
  if (!trimmed) return null;
  const hasHeader = /^WEBVTT(?:[ \t\n]|$)/.test(trimmed);
  const blocks = trimmed.split(/\n{2,}/);
  const cues = [];
  for (let i = 0; i < blocks.length; i++) {
    const lines = blocks[i].split('\n');
    const first = lines[0].trim();
    if (i === 0 && hasHeader) continue;
    if (/^(NOTE|STYLE|REGION)(?:\s|$)/.test(first)) continue;
    let timeIdx = lines.findIndex((l) => l.includes('-->'));
    if (timeIdx < 0) continue;
    const parts = lines[timeIdx].split('-->');
    if (parts.length < 2) continue;
    const start = parseStamp(parts[0]);
    const end = parseStamp(parts[1].trim().split(/\s+/)[0]);
    if (start === null || end === null || end <= start) continue;
    const text = cleanCueText(lines.slice(timeIdx + 1).join('\n'));
    if (text) cues.push({ start, end, text });
  }
  if (!hasHeader && !cues.length) return null;
  cues.sort((a, b) => a.start - b.start || a.end - b.end);
  return cues;
}

// Active cue text at `seconds`, with multiple overlapping cues joined by line breaks.
export function cueAt(cues, seconds) {
  if (!Array.isArray(cues) || !cues.length || !Number.isFinite(seconds)) return '';
  const active = [];
  for (let i = 0; i < cues.length; i++) {
    const cue = cues[i];
    if (cue.start > seconds) break;
    if (seconds <= cue.end) active.push(cue.text);
  }
  return active.join('\n');
}
