// Which video file, which voice and which subtitles somebody gets, and which one comes next when that is not right. No DOM in here.
// Files work the same way everywhere: a list from best to worst, a place in it, and what was refused on the way.
// Supports both live service play sessions (`session` passed in) and ?demo=1 sample data.
import { OFF, ORIGINAL, normLang, subtitleList } from './options.js';
import { playKey } from './library.js';
import { source } from './source.js';
import { store } from './store.js';

const originalOf = (id) => source.demo?.originalOf(id) ?? 'en';
const videoFiles = (route) => source.demo?.videoFiles(route) ?? [];
const subtitleFiles = (route) => source.demo?.subtitleFiles(route) ?? [];

const QUALITIES = ['4K', 'Full HD', 'HD', 'SD'];
const HOW = ['inside', 'exact', 'lined'];
const LINES_MOST = 3; // languages in the menu itself, the others are behind "More languages"

// What somebody chose while watching this title. It counts for every episode of it.
const pickOf = (route) => store.me.options.picks[route.id] ?? {};
export const withPick = (route, change) => ({ ...store.me.options.picks, [route.id]: { ...pickOf(route), ...change } });

// Real service session helpers -----------------------------------------------

// Creates a mutable playback session model from a normalized service `status: "ready"` payload.
export function createPlaySession(data, { allowEmbedded = true, countsHidden = false } = {}) {
  const session = {
    playId: data.playId,
    allowEmbedded,
    countsHidden,
    watchedBefore: Boolean(data.watchedBefore),
    parts: data.parts ?? [],
    stream: data.stream ?? null,
    chosenId: data.chosen ?? null,
    chosenBytes: data.chosenBytes ?? 0,
    // Keep initial file order per quality so "1 of 14" -> "2 of 14" stays stable after rejecting.
    groups: (data.groups ?? []).map((g) => ({
      quality: g.quality,
      qualityKey: g.qualityKey,
      files: g.files.map((f) => ({ ...f })),
    })),
    serviceAudio: data.audio ?? [],
    defaultAudio: data.defaultAudio ?? null,
    serviceSubtitles: data.subtitles ?? [],
    defaultSubtitle: data.defaultSubtitle ?? null,
    hiddenInside: data.hiddenInside ?? [], // places of the subtitles in the file that this device cannot show
    scenes: data.scenes ?? null, // where the small pictures of the chosen file are
    playerAudio: null,
    playerSubtitles: null,
    mergedAudio: [],
    mergedSubtitles: new Map(), // lang -> Track[]
  };
  for (const g of session.groups) {
    for (const f of g.files) if (f.rejected) store.refused.add(f.id);
  }
  rebuildTracks(session);
  return session;
}

// Applies an updated `status: "ready"` payload from /choose or /reject without scrambling group order.
export function updatePlaySession(session, data) {
  session.playId = data.playId ?? session.playId;
  session.stream = data.stream ?? null;
  session.chosenId = data.chosen ?? null;
  session.chosenBytes = data.chosenBytes ?? 0;
  session.serviceAudio = data.audio ?? [];
  session.defaultAudio = data.defaultAudio ?? null;
  session.serviceSubtitles = data.subtitles ?? [];
  session.defaultSubtitle = data.defaultSubtitle ?? null;
  session.hiddenInside = data.hiddenInside ?? [];
  session.scenes = data.scenes ?? null;
  if (Array.isArray(data.parts) && data.parts.length) session.parts = data.parts;
  // Reset player tracks until the newly loaded file emits its own 'tracks' event.
  session.playerAudio = null;
  session.playerSubtitles = null;
  const freshById = new Map();
  for (const g of data.groups ?? []) {
    for (const f of g.files ?? []) freshById.set(f.id, f);
  }
  for (const g of session.groups) {
    for (const f of g.files) {
      const updated = freshById.get(f.id);
      if (updated) {
        f.rejected = Boolean(updated.rejected);
        if (f.rejected) store.refused.add(f.id);
      }
    }
  }
  rebuildTracks(session);
}

// Everything a play knows about the file that is on, so a version that will not play can give its place back whole.
const OF_THE_FILE = ['stream', 'chosenId', 'chosenBytes', 'serviceAudio', 'defaultAudio', 'serviceSubtitles', 'defaultSubtitle', 'hiddenInside', 'scenes', 'parts'];
export const fileOnNow = (session) => Object.fromEntries(OF_THE_FILE.map((key) => [key, session[key]]));
export function putFileBack(session, file) {
  Object.assign(session, file, { playerAudio: null, playerSubtitles: null });
  rebuildTracks(session);
}

// The same film as a new play: the file and its own tracks stay, only the subtitles have other addresses.
export function renewSubtitles(session, data) {
  session.playId = data.playId ?? session.playId;
  session.serviceSubtitles = data.subtitles ?? [];
  session.defaultSubtitle = data.defaultSubtitle ?? null;
  if (data.chosen === session.chosenId) session.hiddenInside = data.hiddenInside ?? [];
  session.scenes = data.scenes ?? null;
  rebuildTracks(session);
}

// Merges embedded tracks reported by CouchPlayer once the file opens, avoiding doubles and hiding unknown subtitles.
export function applyPlayerTracks(session, { audio, subtitles } = {}) {
  if (!session) return;
  if (Array.isArray(audio)) session.playerAudio = audio;
  if (Array.isArray(subtitles)) session.playerSubtitles = subtitles;
  rebuildTracks(session);
}

// Full ones before those that only translate signs, and what is inside the file before what comes from outside. The rest
// stays in the order of the service: it knows which of them fit this file.
const subtitleRank = (track) => (track.isForced ? 4 : 0) + (track.origin === 'embedded' ? Number(Boolean(track.isSdh)) : 2);
// By rank, and equals the way they came: an old browser mixes those up in a long list.
const bySubtitleRank = (tracks) => tracks.map((track, i) => [subtitleRank(track), i, track])
  .sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(([, , track]) => track);

// These words were held against the film and are in time. Nothing has to be said about them any more.
export function confirmTiming(session, id) {
  const lists = [...(session?.serviceSubtitles ?? []).map((group) => group.tracks ?? []), ...session?.mergedSubtitles.values() ?? []];
  for (const tracks of lists) for (const track of tracks) if (track.id === id) track.sure = true;
}

function rebuildTracks(session) {
  // 1. Audio tracks: combine player tracks (authoritative once opened) with service metadata.
  // Service `track` is the 0-based audio-track position matching CouchPlayer's `index`; `index` is the container stream index used by `default_audio`.
  const audioList = [];
  if (Array.isArray(session.playerAudio) && session.playerAudio.length) {
    const svc = session.serviceAudio ?? [];
    const hasTrackNums = svc.length > 0 && svc.every((s) => Number.isInteger(s.track));
    const candidates = session.playerAudio.map((pt, i) => {
      const idx = Number.isInteger(pt.index) ? pt.index : i;
      const matched = svc.find((s) => s.track === idx)
        ?? (!hasTrackNums ? (svc[idx] ?? svc.find((s) => s.index === idx) ?? null) : null);
      const lang = normLang(pt.language) || normLang(matched?.language) || '';
      return {
        playerId: pt.id ?? idx,
        index: idx,
        language: lang,
        playable: Boolean(matched),
        isDefault: Boolean((matched && session.defaultAudio != null && matched.index === session.defaultAudio)
          || matched?.isDefault || pt.active),
      };
    });
    // When the service provided explicit playable `track` indices and at least one matched, keep only playable audio tracks.
    const matchedOnly = hasTrackNums ? candidates.filter((c) => c.playable) : [];
    const chosen = matchedOnly.length ? matchedOnly : candidates;
    for (const c of chosen) audioList.push(c);
  } else {
    (session.serviceAudio ?? []).forEach((sa, i) => {
      const trackIdx = Number.isInteger(sa.track) ? sa.track : i;
      audioList.push({
        playerId: trackIdx,
        index: trackIdx,
        language: normLang(sa.language),
        playable: true,
        isDefault: Boolean((session.defaultAudio != null && sa.index === session.defaultAudio) || sa.isDefault),
      });
    });
  }
  session.mergedAudio = audioList;

  // 2. Subtitle tracks: inside the file -> matched (made for this file) -> other. No doubles, no unknown embedded.
  const byLang = new Map();
  const addTrack = (track) => {
    if (!track.language) return;
    if (!byLang.has(track.language)) byLang.set(track.language, []);
    byLang.get(track.language).push(track);
  };

  // External tracks from the service (matched + other).
  const svcEmbedded = [];
  for (const entry of session.serviceSubtitles ?? []) {
    for (const t of entry.tracks ?? []) {
      if (t.origin === 'embedded') {
        svcEmbedded.push(t);
      } else {
        addTrack({ ...t });
      }
    }
  }

  // Embedded tracks:
  // - Disabled completely when this device cannot show inside subtitles (e.g. browser with inside_subtitles: []).
  // - Once CouchPlayer reports tracks from the open file, match against service embedded by 0-based `track` first, then language, with no doubles.
  // - Before CouchPlayer reports, include service embedded tracks when allowed.
  if (session.allowEmbedded && Array.isArray(session.playerSubtitles)) {
    const usedSvc = new Set();
    session.playerSubtitles.forEach((pt, i) => {
      const idx = Number.isInteger(pt.index) ? pt.index : i;
      if (session.countsHidden && session.hiddenInside.includes(idx)) return;
      let lang = normLang(pt.language);
      let matched = svcEmbedded.find((s, k) => !usedSvc.has(k) && s.track === idx) ?? null;
      if (!matched && lang) {
        matched = svcEmbedded.find((s, k) => !usedSvc.has(k) && s.track == null && s.language === lang) ?? null;
      }
      if (!matched && !lang && svcEmbedded[idx] && svcEmbedded[idx].track == null && !usedSvc.has(idx)) {
        matched = svcEmbedded[idx];
      }
      if (matched) {
        usedSvc.add(svcEmbedded.indexOf(matched));
        if (!lang) lang = matched.language;
      }
      // Unknown subtitles inside a file: show nothing there.
      if (!lang) return;
      addTrack({
        id: matched?.id ?? `embedded:${pt.id ?? idx}`,
        language: lang,
        origin: 'embedded',
        how: 'inside',
        playerId: pt.id ?? idx,
        index: idx,
        url: null,
        isForced: Boolean(matched?.isForced),
        isSdh: Boolean(matched?.isSdh),
        sure: true,
      });
    });
  } else if (session.allowEmbedded) {
    svcEmbedded.forEach((st, i) => {
      if (!st.language) return;
      const trackIdx = Number.isInteger(st.track) ? st.track : i;
      addTrack({
        ...st,
        how: 'inside',
        playerId: trackIdx,
        index: trackIdx,
        sure: true,
      });
    });
  }

  for (const [lang, list] of byLang) {
    // Deduplicate identical ids or identical external urls.
    const seen = new Set();
    const deduped = [];
    for (const t of bySubtitleRank(list)) {
      const key = t.origin === 'embedded' ? `emb:${t.playerId ?? t.index}:${t.language}` : (t.url ? `url:${t.url}` : `id:${t.id}`);
      if (seen.has(key)) continue;
      seen.add(key);
      deduped.push(t);
    }
    byLang.set(lang, deduped);
  }
  session.mergedSubtitles = byLang;
}

export function sessionFileById(session, id) {
  if (!session || !id) return null;
  for (const g of session.groups) {
    const found = g.files.find((f) => f.id === id);
    if (found) return found;
  }
  return null;
}

// Finds the best player audio track object matching the wanted language code.
export function audioTrackFor(session, language) {
  if (!session?.mergedAudio?.length) return null;
  if (language) {
    const exact = session.mergedAudio.find((a) => a.language === language);
    if (exact) return exact;
  }
  return session.mergedAudio.find((a) => a.isDefault) ?? session.mergedAudio[0];
}

// The voice ------------------------------------------------------------------

// Every language the file speaks. Commentary and described audio are not the movie itself, so they never count.
export function spokenIn(video, session = null) {
  if (session) {
    const fromMerged = [...new Set(session.mergedAudio.map((a) => a.language).filter(Boolean))];
    if (fromMerged.length) return fromMerged;
  }
  if (!video?.audio?.length) return [];
  return [...new Set(video.audio.filter((a) => !a.kind || a.kind === 'main').map((a) => normLang(a.language) || a.language).filter(Boolean))];
}

function originalVoice(route, video, session) {
  if (session) {
    const def = session.mergedAudio.find((a) => a.isDefault && a.language);
    if (def) return def.language;
    const first = session.mergedAudio.find((a) => a.language);
    if (first) return first.language;
  }
  if (source.isDemo) return originalOf(route.id);
  return spokenIn(video, session)[0] ?? 'en';
}

const voices = (route, video, session) => store.me.options.audio.map((l) => (l === ORIGINAL ? originalVoice(route, video, session) : l));

export function audioNow(route, video, session = null) {
  const there = spokenIn(video, session);
  if (!there.length) return null;
  const picked = pickOf(route).audio;
  const resolvedPick = picked === ORIGINAL ? originalVoice(route, video, session) : picked;
  return [resolvedPick, ...voices(route, video, session)].find((l) => l && there.includes(l)) ?? there[0];
}

// The place in a list -------------------------------------------------------

const isOpen = (file) => !store.refused.has(file.id) && !store.broken.has(file.id);
export const isReady = (file) => Boolean(file.instant) && isOpen(file);
// The best one that nobody refused. With all of them refused, the best one that works.
const best = (files) => files.find(isOpen) ?? files.find((f) => !store.broken.has(f.id)) ?? null;
export const placeIn = (files, now) => (now ? files.findIndex((f) => f.id === now.id) : -1);
export const following = (files, now) => files.slice(placeIn(files, now) + 1).find(isOpen) ?? null;
export const preceding = (files, now) => files.slice(0, Math.max(0, placeIn(files, now))).reverse().find((f) => !store.broken.has(f.id)) ?? null;

// Video ----------------------------------------------------------------------

// Starts at once first, then their subtitles, then their spoken language, then the better picture.
function byWorth(route) {
  const [words] = subtitleList(store.me.options);
  const [voice] = voices(route, null, null);
  const worth = (file) => [file.instant, file.languages.includes(words), spokenIn(file).includes(voice), file.picture].map(Number);
  return (a, b) => {
    const [x, y] = [worth(a), worth(b)];
    const i = x.findIndex((n, k) => n !== y[k]);
    return i < 0 ? 0 : y[i] - x[i];
  };
}

// Another one to try: ready before a download, and rather in the same quality. A download only when nothing is ready.
export function nextVideo(route, now, session = null, skip = null) {
  const usable = (f) => isOpen(f) && !skip?.has(f.id);
  const usableReady = (f) => Boolean(f.instant) && usable(f);
  const here = inQuality(route, now.quality, session).filter((f) => f.id === now.id || usable(f));
  const after = here.slice(placeIn(here, now) + 1);
  const others = () => QUALITIES.filter((q) => q !== now.quality).flatMap((q) => inQuality(route, q, session));
  return after.find(usableReady) ?? here.find((f) => f.id !== now.id && usableReady(f)) ?? others().find(usableReady) ?? after[0] ?? null;
}

export function inQuality(route, quality, session = null) {
  if (session) return session.groups.find((g) => g.quality === quality)?.files ?? [];
  return videoFiles(route).filter((f) => f.quality === quality).sort(byWorth(route));
}

const same = (files, file) => files.find((f) => f.id === file?.id) ?? null;

// One row for every quality there is: the file that is playing, or else the best one.
export function qualityRows(route, now, session = null) {
  if (session) {
    return session.groups.map((g) => (now?.quality === g.quality ? now : best(g.files) ?? g.files[0])).filter(Boolean);
  }
  return QUALITIES.map((quality) => {
    if (now.quality === quality) return now;
    const files = inQuality(route, quality);
    return best(files) ?? files[0] ?? null;
  }).filter(Boolean);
}

// What this person is watching it from. Someone who chose a quality keeps it for the next episode.
export function videoNow(route, session = null) {
  if (session) {
    const chosen = sessionFileById(session, session.chosenId);
    if (chosen) return chosen;
    for (const g of session.groups) {
      const candidate = best(g.files);
      if (candidate) return candidate;
    }
    return session.groups[0]?.files[0] ?? null;
  }
  const kept = same(videoFiles(route), { id: store.playing.get(playKey(route)) });
  if (kept) return kept;
  const rows = QUALITIES.map((quality) => best(inQuality(route, quality))).filter(Boolean);
  return rows.find((f) => f.quality === store.quality) ?? rows.find((f) => f.instant) ?? rows[0];
}

// Subtitles ------------------------------------------------------------------

const rank = (file) => HOW.indexOf(file.how) * 2 + (file.sure ? 0 : 1);

// Best first: the video file's own, then made for this file, then lined up by a program.
export function subtitlesIn(route, video, language, session = null) {
  if (!language) return [];
  if (session) return session.mergedSubtitles.get(language) ?? [];
  return [
    ...video.languages.includes(language) ? [{ id: `${video.id}|${language}`, language, how: 'inside', sure: true }] : [],
    ...subtitleFiles(route).filter((f) => f.language === language),
  ].sort((a, b) => rank(a) - rank(b));
}

export function subtitleLanguages(route, video, session = null) {
  if (session) return [...session.mergedSubtitles.keys()];
  return [...new Set([...video.languages, ...subtitleFiles(route).map((f) => f.language)])];
}

// The first language on their list that this video has (with at least one working subtitle).
export function readable(route, video, session = null) {
  return subtitleList(store.me.options).find((l) => best(subtitlesIn(route, video, l, session))) ?? null;
}

// The language on the screen, or null for none. What they chose for this title goes before their list.
export function wordsNow(route, video, session = null) {
  const { subtitles } = pickOf(route);
  if (subtitles === OFF || (!subtitles && !store.me.options.subtitlesOn)) return null;
  return subtitles && best(subtitlesIn(route, video, subtitles, session)) ? subtitles : readable(route, video, session);
}

// The languages in the menu: their list and what they are reading now. The rest is behind "More languages".
export function wordsMenu(route, video, session = null) {
  const now = wordsNow(route, video, session);
  const list = subtitleList(store.me.options);
  const first = now && !list.slice(0, LINES_MOST).includes(now) ? [now, ...list.slice(0, LINES_MOST - 1)] : list.slice(0, LINES_MOST);
  return { first, others: [...new Set([...list, ...subtitleLanguages(route, video, session)])].filter((l) => !first.includes(l)) };
}

const placeOf = (route, language) => `${playKey(route)}|${language}`;
export function subtitlesNow(route, video, language, session = null) {
  const files = subtitlesIn(route, video, language, session);
  const kept = same(files, { id: store.playing.get(placeOf(route, language)) });
  if (kept && !store.broken.has(kept.id)) return kept;
  return best(files);
}
export const keepSubtitles = (route, file) => store.playing.set(placeOf(route, file.language), file.id);
export const keepVideo = (route, file) => store.playing.set(playKey(route), file.id);
