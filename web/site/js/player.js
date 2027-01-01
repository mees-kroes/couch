// Video player: runs on CouchPlayer (Tizen AVPlay, Android ExoPlayer, or browser HTML5 via bridge.js)
// against the real service, and keeps the local mock player for ?demo=1 and Live TV previews.
import { artOf } from './art.js';
import {
  canPlayLive, canSwapInPlayer, countsHiddenSubtitles, describeInPlayer, deviceAbilities, getPlayer, isShell, loadInPlayer, safePlayUrl,
  setVideoBackdrop, swapInPlayer, warmInPlayer,
} from './bridge.js';
import { liveNow } from './clock.js';
import { diary, troubleButton } from './diary.js';
import { button, el, icon } from './dom.js';
import { earlySearcher } from './early.js';
import {
  applyPlayerTracks, audioNow, audioTrackFor, confirmTiming, createPlaySession, fileOnNow, isReady, keepSubtitles,
  keepVideo, nextVideo, putFileBack, readable, renewSubtitles, sessionFileById, subtitlesIn, subtitlesNow,
  updatePlaySession, videoNow, withPick, wordsNow,
} from './files.js';
import { fresh } from './fresh.js';
import { keep } from './keep.js';
import { tr } from './language.js';
import { episode, nextEpisode, nowNext, overAt, placeOf, previousEpisode, runtimeOf, title } from './library.js';
import { channelById } from './live.js';
import { forgetMine, lineOf, lineOfChannel, livePicture, noteOn } from './live-data.js';
import { BigNumber } from './live-number.js';
import { LiveBar, LiveCover, LiveList } from './live-player.js';
import { RealLoading, playInstead } from './loading.js';
import { languageMenu, qualityMenu } from './menus.js';
import { CURVE, TIME, isFull, isNone, leave, riseIn } from './motion.js';
import { NextCard } from './next.js';
import { OFF } from './options.js';
import { Panel } from './panel.js';
import { Parts } from './parts.js';
import { LOCAL_PLACE_FRESH_MS, lastLocalPlace, recentLocalPlace, saveLocalPlace } from './places.js';
import { SceneCard } from './scenes.js';
import { source } from './source.js';
import { store } from './store.js';
import { cleanCueText, cueAt, parseVtt } from './vtt.js';

const SWITCH_MS = 1500;
const START_TIMEOUT_MS = 15000; // B.3: a file that does not start within 15s falls back silently
const START_LONGER_MS = 20000; // a file that is open and only has to fill up gets this much more
const NEAR_S = 3; // a player this close to the saved place needs no jump
const SAME_AGAIN_S = 60; // after this much film, trouble counts as new: the same file is asked for once more
const AGAIN_MS = 10000; // a file that was on already gets this long to come back, and this much more once it is open
const HELD_LOOK_MS = 600; // paused before it began, and this much later somebody still looks: nobody left, it was stopped
const AGAIN_PAUSE_MS = 2000; // a file that breaks at once is not asked for again and again without a pause
const STILL_LOOK_MS = 1000;
const STILL_MS = 10000; // in the middle of a film: this long nothing comes in, so another version goes on
const STILL_BLIND_MS = 15000; // the same for a player that cannot tell whether anything comes in, and after a jump
const STILL_MAX_MS = 30000; // something comes in, but too slowly to go on with
const STILL_JUMP_MS = 2000; // a film that has to load this soon after a jump does so because of the jump
const OLD_TIME_S = 1; // a time this close to where the film was right before a jump was told before the player heard of it
const JUMP_LOAD_MS = 3000; // loading no longer than this after a jump is how it should be, and stays out of the logbook
// The line broke and was tied together again at the wrong place: the film is suddenly minutes further, and nobody asked.
const SLIPPED = 'SLIPPED';
const AHEAD_MAX_S = 240; // our Android app loads less than a minute ahead: further than this is another part of the film
const SLIP_S = 30; // on a TV: this far from where it was in one go
const SLIP_QUIET_MS = 20000; // a film that was moved or opened this short ago moves for that reason
const TICK_MAX_MS = 5000; // a page that was asleep longer than this cannot tell
const JUST_STILL_MS = 20000; // who asks for another version this soon after a standstill means that, not the film
const LINE_EVERY_MS = 3000; // without a connection: how often we look whether there is one again
const KNOCK_EVERY_MS = 10000; // a film that stopped behind its sentence: how often it tries to come back by itself
const KNOCK_MAX_MS = 600000; // and for how long
const REDRAWN_MS = 60000; // a place this device wrote down longer ago is older than what the service knows
const LIVE_START_TIMEOUT_MS = 10000; // B.4: a line of a channel that does not start within 10 s makes room for the next one
const LIVE_SEARCH_MS = 40000; // how long the lines of one channel are tried in all before it is said that nothing comes
const LIVE_STEADY_MS = 30000; // a line that showed a picture this long only had a hiccup: it goes first again
const ZAP_DWELL_MS = 400; // B.5: wait until standing still for 400 ms before opening the new channel
const SUB_RETRY_MAX_S = 10; // C.2: cap Retry-After wait on 429/503 subtitles at 10 s
const AUTO_RETRIES_MAX = 3; // B.3: at most three silent retries before a plain error
const POLL_MS = 750;
const FETCH_POLL_MS = 3000;
const SHORT_MAX_S = 600;
const REPORT_MS = 10000; // B.4: report progress every 10 seconds
const PLACE_SAVE_MS = 15000; // remember place on this device every 15 seconds while playing
const FINISH_PART = 0.98; // counts as finished: begin at the beginning
const OFFLINE_FINISH_PART = 0.9; // offline kept playback counts from 90% on as finished
const START_MIN_S = 5; // below 5 seconds also begins at the beginning
const ENDS_MIN_S = 60; // hide end time when less than a minute is left
const ANEW_EVERY_MS = 30000; // a film the service does not know any more is asked for again this often at most
const QUIET_MS = 4000; // auto-hide controls during real playback
const PREPARE_DELAY_MS = 8000; // C.1: prepare next version 8 s after first picture and after every version change
const PREPARE_RETRY_MS = 30000; // retry a failed /next once, 30 s later
const WARM_RELEASE_MS = 20000; // let go of warmed stream 20 s after menu closes without a press
const EARLY_NEXT_S = 120; // B.7: early-search next episode when 2 minutes are left
const KEPT_PLACE_WAIT_MS = 700; // kept play opens immediately; service place counts if it answers within 700 ms
const LIVE_CLOCK_MS = 30000;
const LIVE_KEEP_WAIT_MS = 1000; // write place down after /play answers, or 1 s later when none comes
const LIVE_RENEW_MS = 60000; // renew an ended programme at most once a minute
const DEMO_MOVE_MS = 600; // in ?demo=1, the video moves 600 ms after opening

const UNKNOWN_MINUTES = 45; // fallback length before metadata arrives
const ELSEWHERE_S = 30; // a part of an estimated length is never exact
const STEP = 10; // seconds
const LOUDER = 0.05;
const SAY_MS = 1500;
const SAY_LONG_MS = 6000; // a sentence, or something to press
const JUMP_IN_MS = 120;
const JUMP_HOLD_MS = 700;
const JUMP_OUT_MS = 160;
const JUMP_CHAIN_MS = 900;
const DROP_HOLD_MS = 300; // a player says within this time that it has to load first
const TAP_DOUBLE_MS = 280;
const LIVE_BAR_MS = 4000; // how long the small channel bar stays up
const LIVE_WATCH_S = 10; // seconds before a channel counts as watched in ?demo=1
const LIVE_WATCHED_MS = 60000; // 60 seconds of moving picture before PUT /api/live/{id}/watched
const REST_S = 2; // after someone moved by hand, before anything is skipped
const GAP = 4; // px between two parts on the time line, in css/base.css
const THUMB = 16; // px, the knob of the browser's own bar, that lies over ours and cannot be seen
// Where the focus of a remote is, when it is not on a button of the bar.
const LINE = -1;
const OFFER = -2;

// Hours only when the whole film has them.
const clock = (sec, total) => {
  const s = Math.max(0, Math.floor(sec));
  const two = (n) => String(n).padStart(2, '0');
  const m = Math.floor(s / 60);
  return total < 3600 ? `${m}:${two(s % 60)}` : `${Math.floor(m / 60)}:${two(m % 60)}:${two(s % 60)}`;
};

const clock24 = (ms) => {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
};

const CHEVRONS = {
  forward: ['m6 6 6 6-6 6', 'm15 6 6 6-6 6', 'm24 6 6 6-6 6'],
  back: ['m12 6-6 6 6 6', 'm21 6-6 6 6 6', 'm30 6-6 6 6 6'],
};

// Two names of the player say nothing by themselves ("something unexpected"): for the logbook the reason goes along.
function failureWords(error, unknown = 'PLAYER_ERROR') {
  const code = error?.code || unknown;
  return error?.message && /_(?:FAILED_RUNTIME_CHECK|UNSPECIFIED)$/.test(code) ? `${code} ${error.message}` : code;
}

function jumpChevrons(dir) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 36 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.classList.add('icon', 'player-jump-icon');
  for (const d of CHEVRONS[dir > 0 ? 'forward' : 'back']) {
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
  return svg;
}

function formatJump(seconds) {
  const s = Math.round(Math.abs(seconds));
  if (s < 60) return tr('words.seconds', { n: s });
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

// It stands still in the middle: the word of our Android app, and of this page for every other player.
const STOOD_STILL = 'STOOD_STILL';
// How each player says that the connection broke: a browser, our Android app, a Samsung TV.
const isConnection = (code) => code === '2' || /^ERROR_CODE_(IO_|TIMEOUT)|CONNECTION/.test(code ?? '');

// One rule for where a film starts: an unsent place on this phone, or one from the last 10 minutes,
// comes first; otherwise the service's place counts (including 0 when finished elsewhere).
function phoneFirstPlace(profileId, route, { isKept = false } = {}) {
  const unsent = isKept ? keep.offlinePlace(profileId, route) : null;
  const fresh = recentLocalPlace(profileId, route);
  if (unsent && (!fresh || unsent.t >= fresh.t)) return unsent;
  return fresh;
}

function choosePlace({
  local = null, hasService = false, serviceAt = null, expectedSeconds = 0,
  parts = [], fallbackAt = 0, fallbackPending = 0, assumeZeroIfMissing = false,
  finishPart = FINISH_PART,
}) {
  const credits = parts.find((p) => p.kind === 'credits');
  const isBeginning = (seconds, part) => (Number.isFinite(part) && part >= finishPart)
    || (Number.isFinite(seconds) && (seconds < START_MIN_S || (credits && seconds >= credits.start)));

  if (local) {
    const dur = local.total || expectedSeconds || 0;
    const part = dur > 0 ? local.at / dur : 0;
    return { at: isBeginning(local.at, part) ? 0 : local.at, pendingAt: 0, fromPhone: true };
  }

  if (hasService) {
    const sec = serviceAt != null && expectedSeconds > 0 ? serviceAt * expectedSeconds : null;
    if (serviceAt == null || serviceAt <= 0 || isBeginning(sec, serviceAt)) {
      return { at: 0, pendingAt: 0, fromPhone: false };
    }
    return { at: expectedSeconds > 0 ? serviceAt * expectedSeconds : 0, pendingAt: serviceAt, fromPhone: false };
  }

  if (assumeZeroIfMissing) return { at: 0, pendingAt: 0, fromPhone: false };

  if (fallbackPending > 0) {
    const sec = expectedSeconds > 0 ? fallbackPending * expectedSeconds : null;
    if (isBeginning(sec, fallbackPending)) return { at: 0, pendingAt: 0, fromPhone: false };
    return { at: expectedSeconds > 0 ? fallbackPending * expectedSeconds : fallbackAt, pendingAt: fallbackPending, fromPhone: false };
  }
  if (fallbackAt > 0) {
    const part = expectedSeconds > 0 ? fallbackAt / expectedSeconds : 0;
    if (isBeginning(fallbackAt, part)) return { at: 0, pendingAt: 0, fromPhone: false };
    return { at: fallbackAt, pendingAt: 0, fromPhone: false };
  }
  return { at: 0, pendingAt: 0, fromPhone: false };
}

export class Player {
  // snap: where the same player was left.
  constructor(route, snap, view) {
    this.view = view;
    this.route = route;
    const channelId = snap?.channel ?? route.channel;
    this.isReal = !source.isDemo && !channelId;
    this.isRealLive = !source.isDemo && Boolean(channelId);
    if (channelId) {
      const routeLine = snap?.line ?? route.line ?? null;
      const initialLine = routeLine?.list ? lineOf(routeLine.list, routeLine.kind) : null;
      const existingIndex = initialLine ? initialLine.indexOf(channelId) : -1;
      const channel = (existingIndex >= 0 ? initialLine.at(existingIndex) : null)
        ?? channelById(channelId)
        ?? { id: channelId, name: '', country: '', kind: 'general', sources: 1, fromService: !source.isDemo };
      this.startLive(channel, routeLine);
      return;
    }
    const keptEntry = this.isReal ? keep.playable(route) : null;
    this.keptEntry = keptEntry;
    this.isKept = Boolean(keptEntry);
    const existing = title(route.id) ?? (keptEntry ? keep.titleFromEntry(keptEntry, { offlineOnly: keep.isOffline() }) : null);
    const t = this.title = existing ?? { id: route.id, name: '', kind: route.s ? 'series' : 'movie', fromService: true };
    const { s, e } = route;
    const saved = store.progress(t.id);
    const same = saved && (t.kind === 'movie' || (saved.s === s && saved.e === e));
    // Not every film's length is on its page. Then the length it had when it was on here before will do.
    const localSaved = this.isReal ? lastLocalPlace(store.profileId, route) : null;
    const phone = this.isReal ? phoneFirstPlace(store.profileId, route, { isKept: this.isKept }) : null;
    const last = phone ?? localSaved;
    const keptParts = keptEntry ? keep.keptParts(keptEntry) : [];
    const keptSeconds = keptEntry
      ? (keptEntry.info?.episodeRuntime ? keptEntry.info.episodeRuntime * 60
        : keptEntry.info?.runtime ? keptEntry.info.runtime * 60
          : keptEntry.length_ms > 0 ? keptEntry.length_ms / 1000
            : Number(keptEntry.info?.expectedSeconds) || 0)
      : 0;
    const knownSeconds = (runtimeOf(t, { s, e }) || 0) * 60 || keptSeconds || (last?.total || 0);
    this.expectedDuration = knownSeconds;
    this.total = knownSeconds || UNKNOWN_MINUTES * 60;
    this.pendingAt = 0;
    // Where this device was left is only sure when the player is merely drawn again. After a TV that was switched off,
    // or a film that went on somewhere else, the service knows better.
    const isRedrawn = snap?.at != null && Date.now() - snap.t < REDRAWN_MS;
    this.isRedrawn = isRedrawn;
    this.hasRealDuration = !this.isReal && Boolean(knownSeconds);
    this.asksPlace = this.isReal && !this.isKept && !isRedrawn && !source.can('place') && Boolean(!existing || snap?.at != null || (!saved && t.place));
    this.leftAt = this.isReal && !isRedrawn && snap?.at > 0 ? snap.at : 0;
    this.phoneHadPlace = false;
    if (snap?.at != null && (isRedrawn || !this.isReal)) {
      this.at = this.isReal ? snap.at : Math.min(this.total, snap.at);
      this.phoneHadPlace = this.at > 0;
    } else if (this.isReal) {
      const isOfflineKept = this.isKept && keep.isOffline();
      const chosen = choosePlace({
        local: this.isKept ? phone : null,
        hasService: Boolean(same && saved.at > 0),
        serviceAt: same ? saved.at : null,
        expectedSeconds: this.expectedDuration,
        parts: keptParts,
        fallbackAt: 0,
        finishPart: isOfflineKept ? OFFLINE_FINISH_PART : FINISH_PART,
      });
      this.at = chosen.at;
      this.pendingAt = chosen.pendingAt;
      this.phoneHadPlace = chosen.fromPhone || chosen.at > 0 || chosen.pendingAt > 0;
    } else if (same && saved.at > 0 && saved.at < 0.98) {
      this.at = knownSeconds ? Math.min(this.total, saved.at * this.total) : 0;
      if (!knownSeconds) this.pendingAt = saved.at;
    } else {
      this.at = 0;
    }
    const startPaused = Boolean(snap?.startPaused && !channelId);
    this.waitingToPlay = this.isReal && startPaused;
    // A picture that stands still shows where this device left it, not what an older home screen said about it. Who was
    // closed while playing has a later place than the one of the screen.
    const stood = this.waitingToPlay && last?.t > (snap.t ?? 0) ? last : snap;
    this.placeSince = stood?.t ?? 0;
    if (this.waitingToPlay && stood.at > 0) {
      this.at = stood.at;
      this.pendingAt = 0;
    }
    this.begin = this.at;
    this.paused = startPaused || (snap?.paused ?? false);
    this.next = this.isReal ? null : nextEpisode(route);
    this.nextInfo = null;
    this.countdownSeconds = 10;
    this.nextAskAfter = null;
    this.over = this.isReal ? this.total : overAt(t.id, this.total);
    this.stopped = snap?.stopped ?? false; // the viewer does not want the next one
    this.session = null;
    this.video = this.isReal ? null : videoNow(route);
    this.parts = new Parts(route, this.total, { begun: this.isReal ? false : store.hasBegun(route), parts: this.isReal ? [] : null });
    this.rest = 0;
    this.vttCues = null;
    this.vttTrackId = null;
    this.vttSeq = 0;
    this.subAbort = null;
    this.subRetryTimer = null;
    this.subTempSkipped = new Set();
    this.moving = !this.isReal;
    this.autoRetries = 0;
    this.leaving = null; // set while another file is asked for because this one failed
    this.askedAgain = null; // the file that got a second chance after something broke, and where
    this.shown = new Set(); // files that had a moving picture in this player: they are not wrong themselves
    this.troubleAt = null; // the place of the last trouble
    this.knocksSince = null; // since when a film that stopped tries to come back behind its sentence
    this.playId = null;
    this.askedAnewAt = 0;
    this.searching = false;
    this.fetching = false;
    this.checkingShort = false;
    this.shortRejected = false;
    this.streamOpenAt = Date.now();
    this.firstPictureSent = false;
    this.isHeld = false; // paused before the first picture: it begins once somebody is back
    this.heldTimer = null;
    this.isOpenedAgain = false;
    this.stallAt = null;
    this.stallEntry = null;
    this.stallTimer = null;
    this.stallNote = null;
    this.stoodAt = 0; // when it last stood still to load
    this.jumpedAt = 0;
    this.jump = null; // where the film was, until the player tells a time of after the jump
    this.isSceneWaiting = false; // the small picture stays until the film is at the place it shows
    this.tickAt = 0;
    this.endedSent = false;
    this.reportedStart = false;
    this.reportedStop = false;
    this.reportAway = false;
    this.choseAudio = false;
    this.earlyNextSent = false;
    this.manualSwitch = null;
    this.failedQuality = null;
    this.prepared = new Map(); // fileId -> ready payload from /next for this play
    this.wordsAhead = null; // { id, answer }: the words of a version that is not on yet
    this.prepareTimer = null;
    this.prepareRetryTimer = null;
    this.prepareSeq = 0;
    this.warmTimer = null;
    this.warmedUrl = null;
    this.swapSeq = 0;
    this.swapPending = null; // latest pending swap wish (while /reject or /choose is in flight)
    this.activePlayerSwap = null; // swap currently running in this.bridge
    this.swapTried = new Set(); // candidate file ids already requested in this swap chain
    this.justSwappedPaused = false;
    this.jumpDir = 0;
    this.jumpTotal = 0;
    this.jumpAnim = null;
    this.jumpHoldTimer = null;
    this.jumpHideTimer = null;
    this.jumpChainTimer = null;
    this.sceneTimer = null;
    this.tapPendingTimer = null;
    this.tapPendingZone = 0;
    this.tapSkipTimer = null;
    this.tapSkipZone = 0;
    this.errorOverlay = null;
    this.errorButtons = [];
    this.errorAt = 0;
    this.rightText = '';
    this.endsText = '';
    this.endsCheckedAt = 0;
    this.endsTimer = null;
    this.placeTimer = null;
    this.keptPlaceTimer = null;
    this.bridgeUnsubs = [];
    this.bridge = this.isReal ? getPlayer() : null;

    const isPhone = this.view.app.view === 'phone';
    const epName = s ? (episode(t, s, e)?.name ?? keptEntry?.info?.episodeName ?? (same ? saved?.episodeName : null) ?? '') : null;
    const sub = s ? (epName ? `${placeOf({ s, e })}  ${epName}` : placeOf({ s, e })) : null;

    this.titleHeading = el('h1', {}, t.name);
    this.titleSub = el('p', { hidden: !sub }, sub || '');
    this.endsEl = el('p', { class: 'player-ends', hidden: true });
    this.topRightEl = el('div', { class: 'player-top-right', hidden: this.isReal },
      this.endsEl,
      !this.isReal && el('p', { class: 'player-note' }, tr('player.preview')));
    this.caption = el('p', { class: 'player-words', dir: 'auto', hidden: true });
    this.offer = el('div', { class: 'player-offer', role: 'status', hidden: isPhone });
    this.jumpText = el('span', { class: 'player-jump-text' });
    this.jumpEl = el('div', { class: 'player-jump', 'aria-hidden': 'true', hidden: true });
    this.jumpWords = el('p', { class: 'for-ears', role: 'status' });
    this.middleEl = isPhone ? this.makeMiddle() : null;
    this.pictureEl = el('div', { class: 'player-picture', onclick: (event) => this.onPictureClick(event) });
    if (this.isReal) {
      // Never create or touch a <video> element directly: mount CouchPlayer's own web element only when provided.
      if (this.bridge?.platform === 'web' && this.bridge.element) this.pictureEl.append(this.bridge.element);
      // Darkened title picture stands behind the controls until the new picture really moves.
      const stillSrc = artOf(t).small || artOf(t).large;
      this.stillImg = el('img', { class: 'player-still', src: stillSrc || null, alt: '', draggable: 'false' });
      this.pictureEl.append(this.stillImg);
    } else {
      this.pictureEl.append(el('img', { src: artOf(t).large, alt: '', draggable: 'false' }));
    }

    this.el = el('section', { class: `player is-on-line${this.isReal ? ' is-opening' : ''}${this.waitingToPlay ? ' is-waiting' : ''}` },
      this.pictureEl,
      this.jumpEl, this.jumpWords,
      this.middleEl,
      el('header', { class: 'player-top' },
        el('button', { type: 'button', class: 'round player-back', 'aria-label': tr('back'), onclick: () => view.app.back() }, icon('back')),
        el('div', { class: 'player-title' }, this.titleHeading, this.titleSub),
        this.topRightEl),
      this.caption,
      isPhone && this.offer,
      el('footer', { class: 'player-bottom' }, !isPhone && this.offer, this.makeLine(), this.makeBar()));
    // Pressing a button with the mouse leaves the keys to the player.
    this.el.addEventListener('mousedown', (event) => { if (event.target.closest('button')) event.preventDefault(); });
    this.el.addEventListener('pointermove', (event) => { if (event.pointerType !== 'touch') this.wakeControls(); });
    this.focus = LINE;

    if (this.isReal) {
      diary.step('play', 'play', route.id);
      this.paint();
      this.paintTools();
      this.endsTimer = setInterval(() => this.paintEnds({ force: true }), 1000);
      this.bindUnload();
      this.bindReturn();
      if (this.waitingToPlay) {
        this.loadPausedMeta();
      } else if (this.isKept) {
        this.startKept();
      } else {
        this.loadingScreen = new RealLoading(view, t, t.kind === 'movie' ? 'movie' : 'episode');
        view.loading = this.loadingScreen;
        this.el.append(this.loadingScreen.el);
        this.startReal({ refresh: false });
      }
    } else {
      diary.step('play', 'play', route.id);
      this.tick = setInterval(() => this.second(), 1000);
      this.paint();
      this.paintEnds({ force: true });
      this.paintTools();
      this.paintWords();
      this.paintOffer();
    }
  }

  // Real playback lifecycle (service + CouchPlayer) ---------------------------

  // Who leaves while a film or channel is still on its way comes back to one that begins, not to a waiting screen for good.
  bindReturn() {
    this.onReturn = () => {
      if (document.visibilityState === 'hidden') clearTimeout(this.heldTimer);
      else this.beginWhenBack();
    };
    document.addEventListener('visibilitychange', this.onReturn);
  }

  unbindReturn() {
    if (!this.onReturn) return;
    document.removeEventListener('visibilitychange', this.onReturn);
    this.onReturn = null;
  }

  // The player says paused before there was a picture: the app was left, or a call came in.
  holdStart() {
    this.letGoOfStart();
    this.isHeld = true;
    // Standing still now says nothing about the file.
    clearTimeout(this.startTimer);
    clearTimeout(this.liveStartTimer);
    this.startTimer = this.liveStartTimer = null;
    if (document.visibilityState === 'hidden') return;
    this.heldTimer = setTimeout(() => {
      if (this.gone || !this.isHeld) return;
      this.isHeld = false;
      if (this.isRealLive) this.showLivePlay();
      else this.standAtStart();
    }, HELD_LOOK_MS);
  }

  letGoOfStart() {
    this.isHeld = false;
    clearTimeout(this.heldTimer);
    this.heldTimer = null;
  }

  beginWhenBack() {
    if (this.gone || !this.isHeld) return;
    this.letGoOfStart();
    if (this.isRealLive) {
      this.openLiveChannel(this.channel); // what is on now
      return;
    }
    if (this.hasMoved) { // it was on before: it comes back standing still, like every film somebody left
      this.standAtStart();
      return;
    }
    this.streamOpenAt = Date.now(); // the time away is no waiting
    this.watchStart();
    this.bridge?.play();
  }

  // The film stands ready behind the play button.
  standAtStart() {
    clearTimeout(this.startTimer);
    this.startTimer = null;
    this.paused = true;
    if (this.loadingScreen) {
      this.loadingScreen.reveal();
      this.loadingScreen = null;
    }
    this.paint();
    this.wakeControls({ hold: true });
  }

  bindUnload() {
    this.onPageHide = () => {
      const unloadingStop = this.isKept && this.hasMoved && !this.reportedStop;
      const stopAt = unloadingStop ? this.rememberPlace({ forceOffline: true }) : (this.rememberPlace(), 0);
      if (!this.isKept || !keep.isOffline()) this.reportStop({ keepalive: true, offlineAtMs: stopAt });
    };
    this.onVisChange = () => {
      if (document.visibilityState !== 'hidden') return;
      this.rememberPlace();
      // On a TV nobody comes back to a film that is out of sight. On a phone and a computer they only look at something else.
      if (this.view.app.view === 'tv') this.reportStop({ keepalive: true });
    };
    addEventListener('pagehide', this.onPageHide);
    addEventListener('beforeunload', this.onPageHide);
    document.addEventListener('visibilitychange', this.onVisChange);
  }

  unbindUnload() {
    if (this.onPageHide) {
      removeEventListener('pagehide', this.onPageHide);
      removeEventListener('beforeunload', this.onPageHide);
      this.onPageHide = null;
    }
    if (this.onVisChange) {
      document.removeEventListener('visibilitychange', this.onVisChange);
      this.onVisChange = null;
    }
  }

  startKept() {
    if (this.gone || !this.keptEntry) return;
    const entry = this.keptEntry;
    const profileId = store.profileId;
    earlySearcher.pauseForPlay();
    this.closeError();

    const keptSubs = keep.keptSubtitles(entry);
    const keptParts = keep.keptParts(entry);
    this.session = createPlaySession({
      playId: null,
      watchedBefore: Boolean(entry.info?.watchedBefore) || store.hasBegun(this.route),
      parts: keptParts,
      stream: null,
      chosen: null,
      chosenBytes: entry.bytes || 0,
      groups: [],
      audio: [],
      subtitles: keptSubs,
      hiddenInside: entry.info?.hiddenInside,
    }, { allowEmbedded: true, countsHidden: countsHiddenSubtitles() });
    this.session.isKept = true;
    this.video = null;
    if (!this.expectedDuration) {
      const exp = Number(entry.info?.expectedSeconds) || (entry.length_ms > 0 ? entry.length_ms / 1000 : 0);
      if (exp > 0) {
        this.expectedDuration = exp;
        if (!this.hasRealDuration && !this.hasMoved) this.total = exp;
      }
    }
    this.rebuildParts(this.total);

    if (this.route.s) {
      const nextKept = keep.nextKeptEpisode(this.route);
      if (nextKept) {
        this.next = nextKept.route;
        this.nextInfo = nextKept.info;
      }
      this.syncEpisodeButtons();
    }

    this.bindBridge();
    this.openKept(entry.key, this.at);

    if (!keep.isOffline() && source.isConnected() && profileId) {
      this.startKeptCompanion(profileId);
    }
  }

  openKept(keptKey, startTime) {
    this.tracksSeen = null;
    this.isFileOpen = false;
    this.hasRealDuration = false;
    this.moving = false;
    this.checkingShort = false;
    this.shortRejected = false;
    this.streamOpenAt = Date.now();
    this.firstPictureSent = false;
    this.letGoOfStart();
    this.justSwappedPaused = false;
    this.cancelPendingSwap();
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    this.warmedUrl = null;
    this.finishStall();
    this.el.classList.add('is-opening');
    this.el.classList.remove('is-quiet');
    this.paintEnds({ force: true });
    clearTimeout(this.quietTimer);
    clearTimeout(this.startTimer);
    this.startTimer = null;
    this.cancelSubtitleFetch();
    this.subTempSkipped.clear();
    this.vttCues = null;
    this.vttTrackId = null;
    this.caption.textContent = '';
    this.caption.hidden = true;
    if (this.bridge) {
      if (this.view.hasKeyboard) {
        this.bridge.setVolume?.(store.player.volume);
        this.bridge.setMuted?.(store.player.muted);
      }
      loadInPlayer(this.bridge, {
        kept: keptKey,
        startTime: Math.max(0, startTime || 0),
        startPart: this.pendingAt || undefined,
        seconds: this.expectedDuration || undefined,
        autoplay: true,
        ...this.cardWords(),
      });
    }
    this.applySubtitle();
  }

  startKeptCompanion(profileId) {
    const startedAt = Date.now();
    let withinPlaceWindow = true;
    clearTimeout(this.keptPlaceTimer);
    this.keptPlaceTimer = setTimeout(() => {
      this.keptPlaceTimer = null;
      withinPlaceWindow = false;
    }, KEPT_PLACE_WAIT_MS);

    // A place this phone still had to send may be days old. Once it is sent, the service knows best, however late it answers.
    const unsent = keep.offlinePlace(profileId, this.route);
    const hadOldPlace = Boolean(unsent) && startedAt - unsent.t >= LOCAL_PLACE_FRESH_MS;

    const askPlay = async () => {
      if (!keep.isOffline() && source.can('keep')) {
        await keep.flushOfflinePlaces();
        if (this.gone || !this.isKept || keep.isOffline()) return;
      }
      const playRes = await source.playStart(profileId, this.route, { kept: true });
      if (this.gone || !this.isKept) return;
      if (!playRes?.ok || playRes.status !== 'ready' || !playRes.data) return;
      const data = playRes.data;
      this.playId = data.playId;
      if (this.session) {
        this.session.playId = data.playId;
        if (data.parts?.length) this.session.parts = data.parts;
        this.session.watchedBefore = Boolean(data.watchedBefore);
      }
      if (data.expectedSeconds > 0 && !this.expectedDuration) {
        this.expectedDuration = data.expectedSeconds;
        if (!this.hasRealDuration && !this.hasMoved) this.total = this.expectedDuration;
      }
      this.rebuildParts(this.total);

      const inWindow = withinPlaceWindow && (Date.now() - startedAt) <= KEPT_PLACE_WAIT_MS;
      const userMoved = this.isPlaceChosen || this.jumpedAt > startedAt;
      const phone = phoneFirstPlace(profileId, this.route, { isKept: true });
      if (!this.isRedrawn && !userMoved && !phone && (data.hasPlaceAt || source.can('place'))) {
        if (inWindow || !this.phoneHadPlace || hadOldPlace) {
          const dur = this.hasRealDuration ? this.total : this.expectedDuration;
          const chosen = choosePlace({
            local: null,
            hasService: data.hasPlaceAt,
            serviceAt: data.placeAt,
            expectedSeconds: dur,
            parts: data.parts ?? [],
            assumeZeroIfMissing: source.can('place'),
          });
          if (chosen.pendingAt > 0) {
            if (this.hasRealDuration && this.total > 0) {
              const sec = chosen.pendingAt * this.total;
              this.pendingAt = 0;
              this.at = sec;
              this.begin = sec;
              if (Math.abs((this.bridge?.getState?.()?.currentTime ?? 0) - sec) > NEAR_S) {
                this.bridge?.seek(sec);
              }
              this.paint();
              this.paintEnds({ force: true });
            } else {
              this.pendingAt = chosen.pendingAt;
              this.at = chosen.at;
              this.begin = this.at;
            }
          } else {
            const wasPastStart = this.pendingAt > 0 || this.at > NEAR_S || (this.bridge?.getState?.()?.currentTime ?? 0) > NEAR_S;
            this.pendingAt = 0;
            this.at = 0;
            this.begin = 0;
            if (wasPastStart) this.bridge?.seek(0);
            this.paint();
            this.paintEnds({ force: true });
          }
        }
      }

      if (this.moving && !this.reportedStart) {
        this.reportedStart = true;
        this.reportedStop = false;
        this.sendReport('start');
        this.startReporting();
      }
    };
    askPlay();

    source.choice(profileId, this.route.id).then((choiceRes) => {
      if (this.gone || !this.isKept || !choiceRes?.ok || !choiceRes.data) return;
      const data = this.choseAudio
        ? { ...choiceRes.data, audio: store.me.options.picks?.[this.route.id]?.audio }
        : choiceRes.data;
      this.applyChoice(data);
      if (!this.choseAudio && this.session) {
        const track = audioTrackFor(this.session, audioNow(this.route, this.video, this.session));
        if (track) this.bridge?.setAudioTrack(track.playerId ?? track.index);
      }
      this.applySubtitle();
    });

    if (this.route.s) {
      source.nextEpisode(profileId, this.route.id, this.route.s, this.route.e).then((nextRes) => {
        if (this.gone || !this.isKept || !nextRes?.ok || !nextRes.data) return;
        this.applyNextInfo(nextRes.data);
      });
    }
  }

  handleKeptGone() {
    clearTimeout(this.keptPlaceTimer);
    this.keptPlaceTimer = null;
    clearTimeout(this.startTimer);
    this.startTimer = null;
    this.stopReporting();
    this.finishStall();
    const key = this.keptEntry?.key;
    if (key) keep.markGone(key);
    const resumeAt = this.at || 0;
    const resumePending = this.pendingAt || 0;
    this.isKept = false;
    this.keptEntry = null;
    this.playId = null;
    this.reportedStart = false;
    this.reportedStop = false;
    this.session = null;
    this.video = null;
    this.moving = false;
    this.hasMoved = false;
    this.bridge?.stop();
    setVideoBackdrop(false);
    this.at = resumeAt;
    this.pendingAt = resumePending;
    this.begin = resumeAt;
    if (resumeAt > 0 || resumePending > 0) this.isPlaceChosen = true;
    if (keep.isOffline()) {
      this.showLoadingFailure(tr('player.broken'), false);
      return;
    }
    this.startReal({ refresh: false });
  }

  async startReal({ refresh = false } = {}) {
    const profileId = store.profileId;
    if (!profileId || this.gone) return;
    earlySearcher.pauseForPlay();
    clearTimeout(this.pollTimer);
    this.searching = true;
    this.autoRetries = 0;
    this.closeError();
    if (!this.loadingScreen) {
      this.loadingScreen = new RealLoading(this.view, this.title, this.title.kind === 'movie' ? 'movie' : 'episode');
      this.view.loading = this.loadingScreen;
      this.el.append(this.loadingScreen.el);
    } else {
      this.loadingScreen.showWaiting();
    }

    const abilities = deviceAbilities();
    const tasks = [
      source.playStart(profileId, this.route, { early: false, refresh, canPlay: abilities }),
      source.choice(profileId, this.route.id),
      this.route.s ? source.nextEpisode(profileId, this.route.id, this.route.s, this.route.e) : null,
      this.asksPlace || !this.title.name ? source.titleDetail(profileId, this.route.id, this.route.s) : null,
    ];
    const [playRes, choiceRes, nextRes, detailRes] = await Promise.all(tasks);
    if (this.gone) {
      if (playRes?.ok && playRes.status === 'searching' && playRes.playId) {
        source.playCancel(profileId, playRes.playId);
      }
      return;
    }

    if (detailRes?.ok && detailRes.data?.title) {
      store.syncTitleDetail(profileId, detailRes.data);
      this.title = detailRes.data.title;
      this.titleHeading.textContent = this.title.name;
      this.loadingScreen?.setTitle?.(this.title);
      const stillSrc = artOf(this.title).small || artOf(this.title).large;
      if (this.stillImg && stillSrc && !this.stillImg.getAttribute('src')) this.stillImg.src = stillSrc;
      const ep = this.route.s ? detailRes.data.episodes?.find((x) => x.n === this.route.e) : null;
      if (ep?.name) {
        this.titleSub.textContent = `${placeOf(this.route)}  ${ep.name}`;
        this.titleSub.hidden = false;
      }
      const freshRuntime = ep?.runtime || runtimeOf(this.title, this.route);
      if (freshRuntime && !this.expectedDuration) {
        this.expectedDuration = freshRuntime * 60;
        if (!this.hasMoved) this.total = this.expectedDuration;
      }
    }
    if (this.asksPlace) this.takePlace(detailRes?.ok ? detailRes.data?.title?.place : null);

    if (choiceRes?.ok && choiceRes.data) this.applyChoice(choiceRes.data);
    if (nextRes?.ok && nextRes.data) this.applyNextInfo(nextRes.data);

    // Remembered title no longer exists after a service update -> refresh quietly, never show an error.
    if (playRes?.notFound) {
      this.searching = false;
      source.dropStaleTitle(profileId, this.route.id);
      if (this.view.app.stack.length > 1) this.view.app.back();
      else this.view.app.open('home');
      return;
    }

    if (!playRes?.ok) {
      this.searching = false;
      this.showLoadingFailure(tr(`wait.none.${this.word}`), true);
      return;
    }
    this.playId = playRes.playId ?? this.playId;
    if (playRes.status === 'searching') {
      this.pollReal(profileId, this.playId);
      return;
    }
    if (playRes.status === 'fetching') {
      this.enterFetching(profileId, this.playId, playRes);
      return;
    }
    this.searching = false;
    this.handlePlayResult(playRes, abilities);
  }

  // Restored paused on phone/laptop: fill title details and saved place without starting the stream or sound.
  async loadPausedMeta() {
    const profileId = store.profileId;
    if (!profileId || this.gone || (this.isKept && keep.isOffline())) return;
    const res = await source.titleDetail(profileId, this.route.id, this.route.s);
    if (this.gone || !this.waitingToPlay) return;
    if (res.notFound) {
      source.dropStaleTitle(profileId, this.route.id);
      if (this.view.app.stack.length > 1) this.view.app.back();
      else this.view.app.open('home');
      return;
    }
    if (res.ok && res.data?.title) {
      store.syncTitleDetail(profileId, res.data);
      this.title = res.data.title;
      this.titleHeading.textContent = this.title.name;
      const stillSrc = artOf(this.title).small || artOf(this.title).large;
      if (this.stillImg && stillSrc && !this.stillImg.getAttribute('src')) this.stillImg.src = stillSrc;
      const ep = this.route.s ? res.data.episodes?.find((x) => x.n === this.route.e) : null;
      if (ep?.name) {
        this.titleSub.textContent = `${placeOf(this.route)}  ${ep.name}`;
        this.titleSub.hidden = false;
      }
      const freshRuntime = ep?.runtime || runtimeOf(this.title, this.route);
      if (freshRuntime && !this.expectedDuration) {
        this.expectedDuration = freshRuntime * 60;
        if (!this.hasMoved) this.total = this.expectedDuration;
      }
    }
    if (this.asksPlace) this.takePlace(res.ok ? res.data?.title?.place : null);
    else this.followPlace(res.ok ? res.data?.title?.place : null);
    this.paint();
  }

  // The film that stands still here may have gone on somewhere else since. The same order as when it starts: a place this
  // device kept a moment ago, then the one the service knows.
  followPlace(place) {
    const { s, e } = this.route;
    if (this.isPlaceChosen || !this.expectedDuration || !(place?.at > 0) || place.at >= FINISH_PART) return;
    if ((s && (place.s !== s || place.e !== e)) || phoneFirstPlace(store.profileId, this.route, { isKept: this.isKept })) return;
    const there = place.at * this.total;
    if (Math.abs(there - this.at) < ELSEWHERE_S) return;
    this.at = there;
    this.begin = there;
    this.placeSince = Date.now();
  }

  // A service that was started again no longer knows the film that is on, although the picture goes on. Then the film
  // is asked for once more, without a word, and the question is put again.
  async aboutPlay(ask) {
    const res = await ask(this.playId);
    if (res.error !== 'unknown_play' || !await this.askAnew()) return res;
    return ask(this.playId);
  }

  askAnew() {
    if (this.askingAnew) return this.askingAnew; // two parts of the player found out at once: both wait for the same answer
    const asking = this.startAnew();
    const done = () => { if (this.askingAnew === asking) this.askingAnew = null; };
    this.askingAnew = asking;
    asking.then(done, done);
    return asking;
  }

  async startAnew() {
    if (this.gone || Date.now() - this.askedAnewAt < ANEW_EVERY_MS) return false;
    this.askedAnewAt = Date.now();
    const profileId = store.profileId;
    if (this.isKept) {
      if (keep.isOffline()) return false;
      const res = await source.playStart(profileId, this.route, { kept: true });
      if (this.gone || !this.isKept || !res.ok || res.status !== 'ready') return false;
      this.playId = res.playId;
      if (this.session) this.session.playId = res.playId;
      return true;
    }
    let res = await source.playStart(profileId, this.route, { canPlay: deviceAbilities() });
    while (!this.gone && res.ok && res.status === 'searching') {
      await new Promise((done) => { setTimeout(done, POLL_MS); });
      res = await source.playPoll(profileId, res.playId);
    }
    // The subtitles belong to a file, so the one that is on has to be the chosen one.
    if (!this.gone && res.ok && res.status === 'ready' && this.video && res.data.chosen !== this.video.id) {
      const same = await source.playChoose(profileId, res.playId, this.video.id);
      if (same.ok && same.status === 'ready') res = same;
    }
    if (this.gone || !this.session || !res.ok || res.status !== 'ready') return false;
    this.playId = res.playId;
    this.prepared.clear();
    renewSubtitles(this.session, res.data);
    return true;
  }

  get word() { return this.title?.kind === 'movie' ? 'movie' : 'episode'; }
  get canSwap() { return Boolean(this.isReal && canSwapInPlayer(this.bridge)); }
  get isSwapping() { return Boolean(this.swapPending || this.activePlayerSwap); }

  // The saved place according to the service. Without an answer, the place this device was left at.
  takePlace(place) {
    this.asksPlace = false;
    const { s, e } = this.route;
    if (place?.at > 0 && place.at < 0.98 && (!s || (place.s === s && place.e === e))) {
      this.pendingAt = place.at;
      this.at = this.expectedDuration ? place.at * this.total : 0;
    } else if (this.leftAt) {
      this.at = this.leftAt;
      this.pendingAt = 0;
    }
    this.begin = this.at;
  }

  applyChoice(choice) {
    const pick = {};
    if (choice.audio) pick.audio = choice.audio;
    if (choice.subtitlesOn === false) pick.subtitles = OFF;
    else if (choice.subtitle) pick.subtitles = choice.subtitle;
    if (Object.keys(pick).length) {
      store.me.options.picks = { ...store.me.options.picks, [this.route.id]: pick };
    }
  }

  applyNextInfo(info) {
    this.countdownSeconds = info.countdownSeconds ?? 10;
    this.nextAskAfter = info.askAfter;
    if (info.next) {
      this.next = { name: 'play', id: this.route.id, s: info.next.s, e: info.next.e };
      this.nextInfo = info.next;
      this.syncEpisodeButtons();
    }
  }

  pollReal(profileId, playId) {
    clearTimeout(this.pollTimer);
    this.pollTimer = setTimeout(async () => {
      if (this.gone || !this.searching) return;
      const res = await source.playPoll(profileId, playId);
      if (this.gone || !this.searching) return;
      if (res.ok && res.status === 'searching') {
        this.pollReal(profileId, playId);
        return;
      }
      if (res.ok && res.status === 'fetching') {
        this.enterFetching(profileId, playId, res);
        return;
      }
      this.searching = false;
      if (this.startsAnew(res)) return;
      this.handlePlayResult(res, deviceAbilities());
    }, POLL_MS);
  }

  // Somebody is still waiting for a film the service forgot: it begins again, and the waiting goes on.
  startsAnew(res) {
    if (res.error !== 'unknown_play' || Date.now() - this.askedAnewAt < ANEW_EVERY_MS) return false;
    this.askedAnewAt = Date.now();
    this.startReal();
    return true;
  }

  enterFetching(profileId, playId, { since = null, progress = null, instead = null } = {}) {
    this.fetching = true;
    this.searching = false;
    this.playId = playId ?? this.playId;
    clearTimeout(this.startTimer);
    this.startTimer = null;
    clearTimeout(this.pollTimer);
    this.pollTimer = null;
    this.stopReporting();
    this.finishStall();
    this.cancelPrepare();
    this.releaseWarm();
    this.cancelPendingSwap();
    this.bridge?.stop();
    setVideoBackdrop(false);
    this.closeError();
    if (!this.loadingScreen) {
      this.loadingScreen = new RealLoading(this.view, this.title, this.word);
      this.view.loading = this.loadingScreen;
      this.el.append(this.loadingScreen.el);
    }
    this.loadingScreen.showFetching({ since, progress, another: this.wayOut(instead) });
    this.pollFetching(profileId, this.playId);
  }

  // Nobody has to wait for a download while there is a version that is ready. It only never starts by itself, because
  // somebody said no to it a moment ago.
  wayOut(instead) {
    if (!instead) return null;
    return async () => {
      if (this.gone || !this.fetching) return;
      this.fetching = false;
      clearTimeout(this.pollTimer);
      this.pollTimer = null;
      this.loadingScreen?.showWaiting();
      store.refused.delete(instead);
      store.broken.delete(instead);
      const res = await source.playChoose(store.profileId, this.playId, instead);
      if (this.gone || this.startsAnew(res)) return;
      this.handlePlayResult(res, deviceAbilities());
    };
  }

  pollFetching(profileId, playId) {
    clearTimeout(this.pollTimer);
    this.pollTimer = setTimeout(async () => {
      if (this.gone || !this.fetching) return;
      const res = await source.playPoll(profileId, playId);
      if (this.gone || !this.fetching) return;
      if (res.ok && res.status === 'fetching') {
        this.loadingScreen?.showFetching({ since: res.since, progress: res.progress, another: this.wayOut(res.instead) });
        this.pollFetching(profileId, playId);
        return;
      }
      if (res.ok && res.status === 'searching') {
        this.fetching = false;
        this.searching = true;
        this.loadingScreen?.showWaiting();
        this.pollReal(profileId, playId);
        return;
      }
      this.fetching = false;
      if (this.startsAnew(res)) return;
      if (res.ok && res.status === 'ready') this.loadingScreen?.showFetchingReady();
      this.handlePlayResult(res, deviceAbilities());
    }, FETCH_POLL_MS);
  }

  handlePlayResult(res, abilities) {
    if (!res?.ok) {
      this.showLoadingFailure(tr(`wait.none.${this.word}`), true);
      return;
    }
    if (res.status === 'fetching') {
      this.enterFetching(store.profileId, res.playId ?? this.playId, res);
      return;
    }
    if (res.status === 'not_playable') {
      this.showLoadingFailure(tr(`wait.notPlayable.${this.word}`), false);
      return;
    }
    if (res.status !== 'ready' || !res.data?.stream) {
      this.showLoadingFailure(tr(`wait.none.${this.word}`), true);
      return;
    }
    const safe = safePlayUrl(res.data.stream);
    if (!safe) {
      this.showLoadingFailure(tr('player.broken'), false);
      return;
    }
    const allowEmbedded = Boolean(abilities?.inside_subtitles?.length || (isShell() && !abilities));
    this.prepared.clear();
    this.cancelPrepare();
    this.releaseWarm();
    this.cancelPendingSwap();
    this.session = createPlaySession(res.data, { allowEmbedded, countsHidden: countsHiddenSubtitles() });
    this.playId = res.data.playId;
    // A card of a half-watched title only knows how much is left, so the length comes from the service.
    if (!this.expectedDuration) this.expectedDuration = res.data.expectedSeconds;
    if (this.expectedDuration && !this.hasRealDuration && !this.hasMoved) this.total = this.expectedDuration;
    this.resolveStartPlace(res.data);
    this.video = videoNow(this.route, this.session);
    this.rebuildParts(this.total);
    this.bindBridge();
    this.openStream(safe, this.at);
  }

  // Picks the starting place in priority order: redrawn player -> unsent/recent phone place -> service place_at -> fallback.
  resolveStartPlace(playData) {
    if (this.isRedrawn || this.hasMoved || this.isPlaceChosen) return;
    const chosen = choosePlace({
      local: phoneFirstPlace(store.profileId, this.route, { isKept: this.isKept }),
      hasService: playData.hasPlaceAt,
      serviceAt: playData.placeAt,
      expectedSeconds: this.expectedDuration,
      parts: playData.parts,
      fallbackAt: this.at,
      fallbackPending: this.pendingAt,
      assumeZeroIfMissing: source.can('place'),
    });
    this.at = chosen.at;
    this.pendingAt = chosen.pendingAt;
    this.begin = this.at;
  }

  rememberPlace({ forceOffline = false } = {}) {
    if (!this.isReal || !this.hasMoved || this.shortRejected || this.checkingShort || this.pendingAt > 0 || this.asksPlace) return 0;
    if (!store.profileId || !this.title?.id) return 0;
    const total = this.hasRealDuration ? this.total : (this.expectedDuration || 0);
    const now = Date.now();
    saveLocalPlace(store.profileId, {
      id: this.title.id,
      s: this.route.s ?? null,
      e: this.route.e ?? null,
      at: this.at,
      total,
    }, now);
    if (this.isKept && (forceOffline || !this.playId || keep.isOffline() || source.isAway() || this.reportAway)) {
      keep.saveOfflinePlace(store.profileId, {
        id: this.title.id,
        s: this.route.s ?? null,
        e: this.route.e ?? null,
        positionMs: Math.round((this.at || 0) * 1000),
        durationMs: total > 0 ? Math.round(total * 1000) : 0,
        atMs: now,
      });
      return now;
    }
    return 0;
  }

  showLoadingFailure(text, allowRetry) {
    const buttons = [
      allowRetry && button(tr('wait.again'), null, { onclick: () => this.startReal({ refresh: true }) }),
      button(tr('back'), null, { onclick: () => this.view.app.back() }),
    ].filter(Boolean);
    if (this.loadingScreen) {
      this.loadingScreen.showError(text, buttons);
    } else {
      this.showErrorOverlay(text, buttons);
    }
  }

  bindBridge() {
    this.unbindBridge();
    if (!this.bridge || typeof this.bridge.on !== 'function') return;
    this.bridgeUnsubs = [
      this.bridge.on('state', (p) => this.onBridgeState(p)),
      this.bridge.on('time', (p) => this.onBridgeTime(p)),
      this.bridge.on('tracks', (p) => this.onBridgeTracks(p)),
      this.bridge.on('cue', (p) => this.onBridgeCue(p)),
      this.bridge.on('ended', () => this.onBridgeEnded()),
      this.bridge.on('error', (p) => this.onBridgeError(p)),
      this.bridge.on('swapped', (p) => this.onBridgeSwapped(p)),
      this.bridge.on('swapfailed', (p) => this.onBridgeSwapFailed(p)),
      this.bridge.on('dark', (p) => diary.step('dark', 'play', `${p?.playback}.${p?.held ? 'held' : 'free'}`)), // the screen of the phone went off
    ];
  }

  unbindBridge() {
    for (const off of this.bridgeUnsubs) off?.();
    this.bridgeUnsubs = [];
  }

  isShortPlaceholder(durationSec) {
    if (!this.isReal || this.isKept || !this.expectedDuration) return false;
    return Number.isFinite(durationSec) && durationSec > 0
      && durationSec < this.expectedDuration / 4
      && durationSec < SHORT_MAX_S;
  }

  noteStall() {
    if (this.stallAt !== null && !this.stallEntry) this.stallEntry = diary.play({ play: this.playId, event: 'stall', ms: 0, file: this.video?.id ?? null });
  }

  finishStall() {
    clearTimeout(this.stallTimer);
    clearTimeout(this.stallNote);
    if (this.stallAt === null) return;
    const ms = Date.now() - this.stallAt;
    if (this.stallEntry) diary.updatePlayMs(this.stallEntry, ms);
    this.stallAt = null;
    this.stallEntry = null;
    this.stoodAt = Date.now();
    if (this.isSceneWaiting) this.scene.hide();
  }

  // Loading in the middle of a film is fine as long as something comes in. When the line fell silent, another version goes
  // on at the same place. What stands still may still go on by itself for as long as that one is being asked for.
  watchStall({ filled = null, movedAt = Date.now() } = {}) {
    if (this.isKept) return;
    clearTimeout(this.stallTimer);
    this.stallTimer = setTimeout(() => {
      if (this.gone || this.stallAt === null || this.paused || this.leaving || this.isSwapping) return;
      const now = Date.now();
      const has = this.bridge?.getState?.()?.filled;
      const tells = Number.isFinite(has);
      const moved = tells && filled !== null && has > filled ? now : movedAt;
      const patience = tells && !this.stallIsJump ? STILL_MS : STILL_BLIND_MS;
      if (now - moved < patience && now - this.stallAt < STILL_MAX_MS) {
        this.watchStall({ filled: tells ? has : null, movedAt: moved });
        return;
      }
      diary.play({ play: this.playId, event: 'file_failed', ms: now - this.stallAt, code: STOOD_STILL, file: this.video?.id ?? null });
      this.handleStreamFailure(STOOD_STILL);
    }, STILL_LOOK_MS);
  }

  // Another version that goes on at once. What somebody refused does not count.
  get hasOtherReady() {
    return Boolean(this.session?.groups?.some((g) => g.files.some((f) => f.id !== this.video?.id && isReady(f))));
  }

  // The same file again, at the same place. One that breaks at once gets a breath in between.
  openAgain({ isAgain = true } = {}) {
    const open = () => this.openStream(this.session.stream, this.at, { isAgain });
    const pause = AGAIN_PAUSE_MS * Math.max(0, this.autoRetries - 1);
    if (!pause) { open(); return; }
    const mark = this.leaving = {};
    clearTimeout(this.againTimer);
    this.againTimer = setTimeout(() => {
      if (this.gone || this.leaving !== mark) return; // it goes on by itself already
      this.leaving = null;
      open();
    }, pause);
  }

  // The sentence stands there with its buttons, and meanwhile the film tries to come back by itself where it was: when
  // everything fell silent at once, it is the line and not the film.
  knock() {
    this.knocksSince ??= Date.now();
    clearTimeout(this.againTimer);
    if (Date.now() - this.knocksSince > KNOCK_MAX_MS) return;
    this.againTimer = setTimeout(() => {
      if (this.gone || !this.errorOverlay || !this.session?.stream) return;
      this.openStream(this.session.stream, this.at, { isAgain: true });
    }, KNOCK_EVERY_MS);
  }

  // This device has no connection, and says so at the top. As soon as there is one the film goes on where it was.
  async waitForLine() {
    const waiting = this.leaving = {};
    for (;;) {
      this.wakeControls({ hold: true });
      await new Promise((done) => { setTimeout(done, LINE_EVERY_MS); });
      if (this.gone || this.leaving !== waiting) return;
      const res = await source.playPoll(store.profileId, this.playId, { quiet: false });
      if (this.gone || this.leaving !== waiting) return;
      if (!res.away) break;
    }
    this.leaving = null;
    this.autoRetries = 0;
    this.openStream(this.session.stream, this.at, { isAgain: true });
  }

  async handleShortStream(durationSec) {
    if (this.gone || this.checkingShort) return;
    this.checkingShort = true;
    this.shortRejected = true;
    this.moving = false;
    clearTimeout(this.startTimer);
    this.startTimer = null;
    this.stopReporting();
    this.finishStall();
    this.cancelPrepare();
    this.releaseWarm();
    this.cancelPendingSwap();
    this.bridge?.stop();
    setVideoBackdrop(false);
    this.el.classList.add('is-opening');
    this.paintEnds({ force: true });
    this.caption.textContent = '';
    this.caption.hidden = true;
    if (!this.loadingScreen) {
      this.loadingScreen = new RealLoading(this.view, this.title, this.word);
      this.view.loading = this.loadingScreen;
      this.el.append(this.loadingScreen.el);
    }
    const failedFileId = this.video?.id ?? null;
    const failedStream = this.session?.stream ?? null;
    diary.play({
      play: this.playId,
      event: 'file_failed',
      ms: Math.round(durationSec * 1000),
      code: 'TOO_SHORT',
      file: failedFileId,
    });
    if (failedFileId) store.broken.add(failedFileId);

    const res = this.playId && store.profileId
      ? await this.aboutPlay((play) => source.playCheck(store.profileId, play, { file: failedFileId }))
      : { ok: false };
    if (this.gone) return;

    if (res.ok && res.status === 'fetching') {
      this.checkingShort = false;
      this.enterFetching(store.profileId, res.playId ?? this.playId, res);
      return;
    }
    if (res.ok && res.status === 'searching') {
      this.checkingShort = false;
      this.searching = true;
      this.loadingScreen?.showWaiting();
      this.pollReal(store.profileId, res.playId ?? this.playId);
      return;
    }
    if (res.ok && res.status === 'ready' && res.data?.stream && safePlayUrl(res.data.stream)) {
      const sameFile = (res.data.chosen && failedFileId && res.data.chosen === failedFileId)
        || (failedStream && res.data.stream === failedStream);
      if (!sameFile) {
        this.checkingShort = false;
        this.shortRejected = false;
        updatePlaySession(this.session, res.data);
        this.video = videoNow(this.route, this.session);
        this.openStream(this.session.stream, this.at);
        return;
      }
    }
    if (res.ok && (res.status === 'failed' || res.status === 'not_playable')) {
      this.checkingShort = false;
      this.handlePlayResult(res, deviceAbilities());
      return;
    }
    this.checkingShort = false;
    this.handleStreamFailure();
  }

  // isAgain: it was on already a moment ago.
  openStream(url, startTime, { isAgain = false } = {}) {
    const safe = safePlayUrl(url);
    if (!safe) {
      clearTimeout(this.startTimer);
      this.startTimer = null;
      this.bridge?.stop();
      setVideoBackdrop(false);
      this.showLoadingFailure(tr('player.broken'), false);
      return;
    }
    this.tracksSeen = null;
    this.isFileOpen = false;
    this.hasRealDuration = false;
    this.moving = false;
    this.checkingShort = false;
    this.shortRejected = false;
    this.streamOpenAt = Date.now();
    this.firstPictureSent = false;
    this.letGoOfStart();
    this.justSwappedPaused = false;
    this.cancelPendingSwap();
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    this.warmedUrl = null;
    this.finishStall();
    this.el.classList.add('is-opening');
    this.el.classList.remove('is-quiet');
    this.paintEnds({ force: true });
    clearTimeout(this.quietTimer);
    clearTimeout(this.startTimer);
    this.cancelSubtitleFetch();
    this.subTempSkipped.clear();
    this.vttCues = null;
    this.vttTrackId = null;
    this.caption.textContent = '';
    this.caption.hidden = true;
    if (!this.loadingScreen) setVideoBackdrop(false);
    this.isOpenedAgain = isAgain;
    this.watchStart();
    if (this.bridge) {
      if (this.view.hasKeyboard) {
        this.bridge.setVolume?.(store.player.volume);
        this.bridge.setMuted?.(store.player.muted);
      }
      loadInPlayer(this.bridge, {
        url: safe,
        startTime: Math.max(0, startTime || 0),
        startPart: this.pendingAt || undefined,
        bytes: this.session?.chosenBytes || undefined,
        seconds: this.expectedDuration || undefined,
        autoplay: true,
        ...this.cardWords(),
      });
    }
    this.applySubtitle();
  }

  // If the file does not start in time, fall back silently.
  watchStart() {
    clearTimeout(this.startTimer);
    this.startTimer = null;
    if (this.isKept) return;
    const giveUp = (mayWait) => {
      if (this.gone) return;
      if (mayWait && this.isFileOpen) {
        this.startTimer = setTimeout(giveUp, this.isOpenedAgain ? AGAIN_MS : START_LONGER_MS, false);
        return;
      }
      diary.play({ play: this.playId, event: 'file_failed', ms: Date.now() - this.streamOpenAt, code: 'START_TIMEOUT', file: this.video?.id ?? null });
      this.handleStreamFailure('START_TIMEOUT');
    };
    this.startTimer = setTimeout(giveUp, this.isOpenedAgain ? AGAIN_MS : START_TIMEOUT_MS, true);
  }

  // For the card the phone or the computer shows of it outside of Couch: the top bar, a locked screen, a watch, the car.
  cardWords() {
    if (this.channel) {
      const p = nowNext(this.channel, new Date());
      return { title: this.channel.name, line: p?.now || undefined, picture: p?.picture || undefined };
    }
    const art = artOf(this.title);
    return {
      title: this.title.name || undefined,
      line: this.route.s ? this.titleSub.textContent.replace('  ', ' · ') : undefined,
      picture: (this.isKept && this.keptEntry?.picture) || art.small || art.large || undefined,
    };
  }

  onBridgeState({ state } = {}) {
    if (this.gone || this.checkingShort) return;
    if (state === 'buffering') {
      if (this.hasMoved && this.stallAt === null) {
        this.stallAt = Date.now();
        this.stallIsJump = this.stallAt - this.jumpedAt < STILL_JUMP_MS;
        if (this.stallIsJump) this.stallNote = setTimeout(() => this.noteStall(), JUMP_LOAD_MS);
        else this.noteStall();
      }
      if (this.stallAt !== null && !this.paused) this.watchStall();
      return;
    }
    if (state === 'playing') {
      const { duration: stateDur, currentTime: stateAt } = this.bridge?.getState?.() ?? {};
      if (this.isShortPlaceholder(stateDur)) {
        this.handleShortStream(stateDur);
        return;
      }
      if (Number.isFinite(stateDur) && stateDur > 0) {
        this.hasRealDuration = true;
        if (Math.abs(stateDur - this.total) > 1) {
          this.total = stateDur;
          this.rebuildParts(this.total);
        }
      }
      if (this.pendingAt > 0 && stateDur > 0) this.goToPlace(stateDur, stateAt); // before "started" is told to the service
      clearTimeout(this.startTimer);
      this.startTimer = null;
      this.letGoOfStart();
      this.paused = false;
      this.justSwappedPaused = false;
      this.moving = true;
      this.hasMoved = true;
      if (this.activePlayerSwap?.isAuto) this.activePlayerSwap.oldResumed = true;
      this.leaving = null;
      this.knocksSince = null;
      if (this.errorOverlay) this.closeError(); // it came back by itself
      if (this.video) this.shown.add(this.video.id);
      if (!this.firstPictureSent) {
        this.firstPictureSent = true;
        diary.play({ play: this.playId, event: 'first_picture', ms: Date.now() - this.streamOpenAt, file: this.video?.id ?? null });
        this.schedulePrepare();
      }
      if (this.stallAt !== null) {
        if (this.stallEntry) diary.play({ play: this.playId, event: 'resumed', ms: Date.now() - this.stallAt, file: this.video?.id ?? null });
        this.finishStall();
      }
      this.el.classList.remove('is-opening');
      if (this.manualSwitch) {
        this.manualSwitch = null;
        this.coming = null;
        this.failedQuality = null;
        this.tell(null);
      }
      if (this.loadingScreen) {
        setVideoBackdrop(true);
        this.loadingScreen.reveal();
        this.loadingScreen = null;
      } else {
        setVideoBackdrop(true);
      }
      this.paint();
      this.paintEnds({ force: true });
      this.paintOffer();
      this.renderExternalCue();
      if (this.reportedStart) this.reportedStop = false;
      if (this.playId && !this.reportedStart) {
        if (Number.isFinite(stateDur) && stateDur > 0) {
          this.reportedStart = true;
          this.reportedStop = false;
          this.sendReport('start');
        } else {
          const tokenPlay = this.playId;
          Promise.resolve().then(() => {
            if (this.gone || this.checkingShort || this.shortRejected || this.reportedStart || this.playId !== tokenPlay) return;
            this.reportedStart = true;
            this.reportedStop = false;
            this.sendReport('start');
          });
        }
      }
      this.startReporting();
      this.scheduleQuiet();
    } else if (state === 'paused') {
      const skipPauseReport = this.justSwappedPaused;
      this.justSwappedPaused = false;
      this.paused = true;
      this.finishStall(); // a film that somebody paused no longer stands still
      this.stopReporting();
      this.rememberPlace();
      this.paint();
      this.wakeControls({ hold: true });
      if (this.reportedStart && !this.reportedStop && !skipPauseReport) this.sendReport('pause');
      if (this.el.classList.contains('is-opening')) this.holdStart();
    }
  }

  onBridgeTime({ currentTime, duration } = {}) {
    if (this.gone || this.checkingShort) return;
    if (this.isShortPlaceholder(duration)) {
      this.handleShortStream(duration);
      return;
    }
    let durationChanged = false;
    if (Number.isFinite(duration) && duration > 0) {
      this.isFileOpen = true;
      if (!this.hasRealDuration) durationChanged = true;
      this.hasRealDuration = true;
      if (Math.abs(duration - this.total) > 1) {
        durationChanged = true;
        this.total = duration;
        this.rebuildParts(this.total);
      }
      if (this.pendingAt > 0 && this.goToPlace(duration, currentTime)) {
        this.paint();
        this.paintEnds({ force: true });
        return;
      }
    }
    if (Number.isFinite(currentTime) && !this.isOldTime(currentTime)) {
      this.jump = null;
      const lost = this.placeBeforeSlip(currentTime);
      if (lost !== null) { this.putBack(lost); return; }
      const prev = this.at;
      this.at = currentTime;
      if (this.rest > 0 && currentTime !== prev) this.rest = Math.max(0, this.rest - Math.abs(currentTime - prev));
    }
    this.paint();
    this.paintEnds({ force: durationChanged });
    this.renderExternalCue();
    if (!this.paused && !this.loadingScreen) {
      const part = !this.rest && this.parts.toSkip(this.at);
      if (part) this.skip(part);
      this.paintOffer({ byItself: true });
      if (this.next && !this.earlyNextSent && this.total > 0 && (this.total - this.at) <= EARLY_NEXT_S) {
        this.earlyNextSent = true;
        if (!keep.isOffline() && !keep.playable(this.next)) {
          earlySearcher.queueNext(store.profileId, this.next);
        }
      }
      this.checkEnd();
    }
  }

  // A player tells the time a few times a second, also just before it hears of a jump. Taken over, such a time moves the
  // line back for a moment, and the next press counts from there.
  isOldTime(currentTime) {
    if (!this.jump || Date.now() - this.jumpedAt > STILL_JUMP_MS || Math.abs(currentTime - this.at) <= OLD_TIME_S) return false;
    const { began, from } = this.jump;
    return currentTime > Math.min(began, from) - OLD_TIME_S && currentTime < Math.max(began, from) + OLD_TIME_S;
  }

  // Where the film was when it went on somewhere else without anybody asking, or null when all is well. Our Android app
  // shows it before it is on the screen: what it has loaded is then far too many minutes ahead.
  placeBeforeSlip(currentTime) {
    const now = Date.now();
    const sinceTick = now - this.tickAt;
    this.tickAt = now;
    if (!this.moving || this.paused || this.isKept || this.isSwapping || this.leaving || !this.video || !this.session?.stream) return null;
    const isOurApp = this.bridge?.platform === 'android';
    const filled = this.bridge?.getState?.()?.filled;
    let at = null;
    if (isOurApp && Number.isFinite(filled) && filled - currentTime > AHEAD_MAX_S) at = currentTime;
    // A phone and a browser have a bar of their own to move a film with, and do not tell. On a TV nobody can but us.
    else if (this.view.app.view === 'tv' && sinceTick < TICK_MAX_MS
      && now - Math.max(this.jumpedAt, this.streamOpenAt) > SLIP_QUIET_MS && Math.abs(currentTime - this.at) > SLIP_S) at = this.at;
    // The same again right after a fresh start: then the file itself has a gap there, and goes on as it is.
    if (at !== null && this.askedAgain?.id === this.video.id && Math.abs(at - this.askedAgain.at) <= SAME_AGAIN_S) return null;
    return at;
  }

  // Moving it back is not enough: the player would find the wrong piece in what it has loaded and land there again.
  // So the same file is opened anew, at the second where it was.
  putBack(at) {
    this.at = at;
    this.finishStall();
    diary.play({ play: this.playId, event: 'file_failed', code: SLIPPED, file: this.video?.id ?? null });
    this.handleStreamFailure(SLIPPED);
  }

  // Now that the length of this file is known, so is the saved place. True when the player still has to jump there:
  // an older app starts at the beginning, one that knows `startPart` is there already.
  goToPlace(duration, currentTime) {
    const target = this.pendingAt * duration;
    this.pendingAt = 0;
    if (target < START_MIN_S) {
      this.at = 0;
      this.begin = 0;
      if ((currentTime || 0) > NEAR_S) {
        this.jumpedAt = Date.now();
        this.bridge?.seek(0);
        return true;
      }
      return false;
    }
    this.at = target;
    this.begin = target;
    if (Math.abs((currentTime || 0) - target) <= NEAR_S) return false;
    this.jumpedAt = Date.now();
    this.bridge?.seek(target);
    return true;
  }

  onBridgeTracks(payload) {
    if (this.gone || !this.session) return;
    // Players also say this after every choice. Only a new list is news, otherwise choosing would call itself.
    const seen = JSON.stringify([payload?.audio, payload?.subtitles].map((list) => (list ?? []).map((t) => [t.id, t.language])));
    if (seen === this.tracksSeen) return;
    this.tracksSeen = seen;
    if (payload?.audio?.length) this.isFileOpen = true;
    applyPlayerTracks(this.session, payload);
    const wantedAudio = audioNow(this.route, this.video, this.session);
    const track = audioTrackFor(this.session, wantedAudio);
    if (track) this.bridge?.setAudioTrack(track.playerId ?? track.index);
    // Re-evaluate subtitles now that embedded tracks inside the file are known.
    this.applySubtitle();
    this.panel?.draw();
  }

  onBridgeCue({ text } = {}) {
    if (this.gone) return;
    const current = this.words;
    if (!current || current.origin !== 'embedded' || !this.moving) {
      if (!this.moving) { this.caption.textContent = ''; this.caption.hidden = true; }
      return;
    }
    const cleaned = cleanCueText(text);
    this.caption.textContent = cleaned;
    this.caption.hidden = !cleaned;
    this.caption.className = `player-words is-${store.me.options.subtitleSize}`;
    this.caption.setAttribute('lang', current.language);
  }

  onBridgeEnded() {
    if (this.gone || this.checkingShort) return;
    clearTimeout(this.startTimer);
    this.stopReporting();
    this.finishStall();
    this.cancelPrepare();
    this.releaseWarm();
    this.endedSent = true;
    diary.play({ play: this.playId, event: 'ended', ms: Math.round((this.at || 0) * 1000), code: 'eof', file: this.video?.id ?? null });
    this.paused = true;
    if (this.total) this.at = this.total;
    this.rememberPlace();
    this.paint();
    this.paintEnds({ force: true });
    this.wakeControls({ hold: true });
    this.checkEnd({ ended: true });
  }

  onBridgeError(payload) {
    if (this.gone || this.checkingShort) return;
    if (this.isKept && payload?.code === 'KEPT_GONE') {
      this.handleKeptGone();
      return;
    }
    if (payload?.code === 'AUTOPLAY_BLOCKED') {
      this.standAtStart();
      return;
    }
    this.finishStall();
    if (this.activePlayerSwap?.isAuto) this.activePlayerSwap.oldResumed = false;
    diary.play({ play: this.playId, event: 'file_failed', code: failureWords(payload), file: this.video?.id ?? null });
    this.handleStreamFailure(payload?.code);
  }

  async handleStreamFailure(code = '') {
    clearTimeout(this.startTimer);
    this.startTimer = null;
    this.stopReporting();
    if (this.gone || this.leaving || this.isSwapping) return; // the next one is being fetched or swapped already
    if (this.isKept) {
      this.bridge?.stop();
      setVideoBackdrop(false);
      this.showErrorOverlay(tr('player.broken'), [button(tr('back'), null, { onclick: () => this.view.app.back() })]);
      return;
    }
    if (this.errorOverlay) { this.bridge?.stop(); this.knock(); return; } // the sentence stands there already
    // A slow start, a bad line or a film that stops halfway is about this moment. Only a file that never showed anything
    // can be wrong itself, and only that one is crossed off for good.
    const isLost = isConnection(code);
    const wasOn = Boolean(this.video && this.shown.has(this.video.id));
    const once = (isLost || code === 'START_TIMEOUT' || wasOn) && source.can('reject_once');
    if (this.troubleAt === null || Math.abs(this.at - this.troubleAt) > SAME_AGAIN_S) this.autoRetries = 0;
    this.troubleAt = this.at;

    // Manual switch from Quality menu failed: stay on what was working.
    if (this.manualSwitch) {
      const { prevFile, before, file } = this.manualSwitch;
      this.manualSwitch = null;
      this.coming = null;
      this.failedQuality = file.quality;
      if (!once) store.broken.add(file.id);
      this.video = prevFile;
      putFileBack(this.session, before);
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      this.openStream(before.stream, this.at);
      this.aboutPlay((play) => source.playChoose(store.profileId, play, prevFile.id)).catch(() => {}); // Couch thinks the other one is on
      return;
    }

    // What broke comes first again, at the same place. What stood still had its chance by itself.
    if ((isLost || (wasOn && code !== STOOD_STILL)) && this.video && this.session?.stream
      && (this.askedAgain?.id !== this.video.id || Math.abs(this.at - this.askedAgain.at) > SAME_AGAIN_S)) {
      this.askedAgain = { id: this.video.id, at: this.at };
      this.openStream(this.session.stream, this.at, { isAgain: wasOn });
      return;
    }
    // Nothing else is ready. Downloading another one takes far longer than this one needs to come back.
    if (once && !this.hasOtherReady && this.session?.stream && this.autoRetries < (wasOn ? AUTO_RETRIES_MAX : 1)) {
      this.autoRetries += 1;
      this.openAgain({ isAgain: wasOn });
      return;
    }
    if (this.video && !once) store.broken.add(this.video.id);

    // Take the next file silently, at the same place, at most three times.
    if (this.autoRetries < AUTO_RETRIES_MAX && this.playId && this.video) {
      this.autoRetries += 1;
      const resumeAt = this.at;
      const failed = this.video.id;
      const leaving = {};
      this.leaving = leaving;
      const res = await this.aboutPlay((play) => source.playReject(store.profileId, play, failed, { once }));
      // A slow file that started in the meantime stays.
      if (this.gone || this.leaving !== leaving) return;
      this.leaving = null;
      if (res.ok && res.status === 'ready' && safePlayUrl(res.data.stream) && res.data.chosen && res.data.chosen !== failed && !store.broken.has(res.data.chosen)) {
        if (this.canSwap && !this.loadingScreen) {
          const nextFile = sessionFileById(this.session, res.data.chosen) ?? { id: res.data.chosen };
          this.cancelPrepare();
          this.beginPlayerSwap({
            seq: ++this.swapSeq,
            file: nextFile,
            refuse: false,
            once,
            wasOn,
            failedId: failed,
            rejected: [],
            startedAt: Date.now(),
            resData: res.data,
            isAuto: true,
            oldResumed: false,
          });
          return;
        }
        updatePlaySession(this.session, res.data);
        this.video = videoNow(this.route, this.session);
        this.openStream(this.session.stream, resumeAt);
        return;
      }
      if (res.away) { this.waitForLine(); return; }
      if (res.ok && res.status === 'fetching') {
        // In the middle of a film nobody is made to wait for a download: back to what there is.
        const same = wasOn && once ? await source.playChoose(store.profileId, this.playId, failed) : null;
        if (this.gone) return;
        if (same?.ok && same.status === 'ready') this.openAgain();
        else this.enterFetching(store.profileId, res.playId ?? this.playId, res);
        return;
      }
    }

    // After 3 automatic retries (or no more files): one plain sentence with "Try another one" and Back.
    this.showBrokenError({ once });
  }

  showBrokenError({ once = false } = {}) {
    this.bridge?.stop();
    setVideoBackdrop(false);
    const hasAnother = Boolean(this.session?.groups?.some((g) => g.files.some((f) => !store.broken.has(f.id))));
    const tryAnother = async () => {
      this.autoRetries = 0;
      this.knocksSince = null;
      clearTimeout(this.againTimer);
      this.closeError();
      if (hasAnother && this.playId && this.video) {
        const res = await this.aboutPlay((play) => source.playReject(store.profileId, play, this.video.id, { once }));
        if (this.gone) return;
        if (res.ok && res.status === 'ready' && safePlayUrl(res.data.stream)) {
          updatePlaySession(this.session, res.data);
          this.video = videoNow(this.route, this.session);
          this.openStream(this.session.stream, this.at);
          return;
        }
        if (res.ok && res.status === 'fetching') {
          this.enterFetching(store.profileId, res.playId ?? this.playId, res);
          return;
        }
      }
      this.startReal({ refresh: true });
    };
    const buttons = [
      button(tr('fix.next'), null, { onclick: () => tryAnother() }),
      button(tr('back'), null, { onclick: () => this.view.app.back() }),
    ];
    if (this.loadingScreen) {
      this.loadingScreen.showError(tr('player.broken'), buttons);
    } else {
      this.showErrorOverlay(tr('player.broken'), buttons);
      if (once && this.shown.size) this.knock();
    }
  }

  showErrorOverlay(text, buttons) {
    this.closeError();
    const all = [...buttons];
    if (!all.some((b) => b?.classList?.contains('btn-trouble'))) {
      all.push(troubleButton({ screen: 'play', words: text, className: 'btn-text' }));
    }
    this.errorButtons = all;
    this.errorAt = 0;
    this.errorOverlay = el('div', { class: 'player-error', role: 'alert' },
      el('p', {}, text),
      el('div', { class: 'player-error-buttons' }, all));
    this.el.classList.add('has-error');
    this.el.append(this.errorOverlay);
    this.focusError(0);
  }

  focusError(at) {
    if (!this.errorButtons.length) return;
    this.errorAt = Math.max(0, Math.min(this.errorButtons.length - 1, at));
    this.errorButtons.forEach((b, i) => b.classList.toggle('is-focus', i === this.errorAt));
    this.errorButtons[this.errorAt].focus({ preventScroll: true });
  }

  closeError() {
    this.errorOverlay?.remove();
    this.errorOverlay = null;
    this.errorButtons = [];
    this.el?.classList.remove('has-error');
  }

  // Progress reporting --------------------------------------------------

  startReporting() {
    this.stopReporting();
    if (!this.isReal) return;
    if (this.playId) {
      this.reportTimer = setInterval(() => {
        if (this.gone || this.paused || !this.reportedStart) return;
        this.sendReport('progress');
      }, REPORT_MS);
    }
    this.placeTimer = setInterval(() => {
      if (this.gone || this.paused) return;
      this.rememberPlace();
    }, PLACE_SAVE_MS);
  }

  stopReporting() {
    clearInterval(this.reportTimer);
    this.reportTimer = null;
    clearInterval(this.placeTimer);
    this.placeTimer = null;
  }

  sendReport(event, { keepalive = false, offlineAtMs = 0 } = {}) {
    if (!this.isReal || !this.playId || !store.profileId || this.checkingShort || this.shortRejected) return;
    const profileId = store.profileId;
    const titleId = this.title?.id ?? null;
    const s = this.route.s ?? null;
    const e = this.route.e ?? null;
    const at = this.pendingAt > 0 ? this.pendingAt * this.total : this.at || 0; // never "at the beginning" while the saved place is not settled
    const positionMs = Math.round(at * 1000);
    const durationMs = this.total > 0 ? Math.round(this.total * 1000) : 0;
    const atMs = offlineAtMs || Date.now();
    const isKept = this.isKept;
    source.playReport(profileId, this.playId, {
      event,
      positionMs,
      durationMs: durationMs > 0 ? durationMs : undefined,
      isPaused: event === 'pause' ? true : this.paused,
      titleId,
      s,
      e,
    }, { keepalive, queueStop: !isKept }).then((res) => {
      if (res.ok) {
        this.reportAway = false;
        // Whatever this phone still had to send from before this moment is old news now.
        if (isKept && titleId) keep.forgetOfflinePlace(profileId, { id: titleId, s, e }, atMs);
        return;
      }
      if (isKept && titleId && (res.away || res.error === 'unknown_play' || !res.status || res.status >= 500)) {
        this.reportAway = true;
        keep.saveOfflinePlace(profileId, { id: titleId, s, e, positionMs, durationMs, atMs });
      }
      if (!this.gone && res.error === 'unknown_play') this.askAnew();
    });
  }

  reportStop({ keepalive = false, offlineAtMs = 0 } = {}) {
    if (!this.isReal || !this.reportedStart || this.reportedStop || this.shortRejected) return;
    this.reportedStop = true;
    this.stopReporting();
    this.sendReport('stop', { keepalive, offlineAtMs });
  }

  // Auto-hide controls while real video plays --------------------------------

  scheduleQuiet() {
    if (!this.isReal) return;
    clearTimeout(this.quietTimer);
    const holdOffer = Boolean(this.offered && this.view.app.view !== 'phone');
    if (!this.moving || this.paused || this.panel || this.card || this.errorOverlay || this.loadingScreen || holdOffer) {
      this.el.classList.remove('is-quiet');
      return;
    }
    this.quietTimer = setTimeout(() => {
      const stillHoldOffer = Boolean(this.offered && this.view.app.view !== 'phone');
      if (this.moving && !this.paused && !this.panel && !this.card && !this.errorOverlay && !this.loadingScreen && !stillHoldOffer) {
        this.el.classList.add('is-quiet');
      }
    }, QUIET_MS);
  }

  wakeControls({ hold = false } = {}) {
    if (!this.isReal) return;
    this.syncEpisodeButtons();
    clearTimeout(this.quietTimer);
    this.el.classList.remove('is-quiet');
    if (!hold) this.scheduleQuiet();
  }

  // Live TV (real service via CouchPlayer, or ?demo=1 preview) ----------------

  startLive(channel, routeLine = null) {
    this.title = null;
    this.channel = channel;
    this.route.channel = channel.id;
    if (routeLine?.list) this.route.line = { list: routeLine.list, kind: routeLine.kind ?? 'all' };
    this.total = 0;
    this.watchedS = 0;
    this.recorded = false;
    this.liveWatchTimer = null;
    this.livePlayingSince = null;
    this.liveWatchedMs = 0;
    this.liveWatchedSent = false;
    this.liveSeq = 0;
    this.liveActiveSeq = null;
    this.liveSource = 0;
    this.liveSources = Math.max(1, channel.sources || 1);
    this.liveWay = null;
    this.liveTried = [];
    this.liveSearchAt = Date.now();
    this.liveMovedAt = null;
    this.liveFailed = false;
    this.liveErrorText = '';
    this.liveTroubleBtn = null;
    this.streamOpenAt = Date.now();
    this.firstPictureSent = false;
    this.liveHasMoved = false;
    this.livePlaying = false;
    this.stallAt = null;
    this.stallEntry = null;
    this.endedSent = false;
    this.bridgeUnsubs = [];
    this.bridge = this.isRealLive ? getPlayer() : null;

    this.liveLine = null;
    this.liveLineUnsub = null;
    this.liveLineSeq = 0;
    this.liveIndex = -1;
    this.liveLocating = false;
    this.livePendingDelta = 0;
    this.liveWaitingIndex = null;
    this.liveLastDir = 1;
    this.liveLastRenewAt = -Infinity;
    this.liveEndTimer = null;
    this.liveAfterOpenTimer = null;
    this.demoMoveTimer = null;
    this.liveListPanel = null;

    this.liveNumber = new BigNumber({
      find: (n) => (this.liveLine ?? lineOfChannel(this.channel)).byNumber(n, { country: this.channel?.country }),
      go: (found) => this.jumpToFound(found),
    });
    this.liveCover = new LiveCover({ number: this.liveNumber });
    this.liveBarView = new LiveBar({
      view: this.view.app.view,
      onZap: (delta) => { this.closeLiveList(); this.zap(delta); },
      onList: () => this.toggleLiveList(),
    });
    this.liveBar = this.liveBarView.el;

    this.liveError = el('p', { class: 'live-error', role: 'status', hidden: true });
    this.liveErrorActions = el('div', { class: 'live-error-actions', hidden: true });
    this.liveErrorBox = el('div', { class: 'live-error-box', hidden: true }, this.liveError, this.liveErrorActions);
    // Live TV has no pause of its own. Pulling out the earbuds or a press in the top bar of the phone does stop it.
    this.livePlayBtn = el('button', {
      type: 'button', class: 'live-play', hidden: true, 'aria-label': tr('player.play'), onclick: () => (this.liveHasMoved ? this.bridge?.play() : this.openLiveChannel(this.channel)),
    }, icon('play'));
    this.pictureEl = el('div', {
      class: 'player-picture',
      onclick: () => {
        if (this.liveListPanel?.isOpen) { this.closeLiveList(); return; }
        this.showLiveBar();
      },
    });
    if (this.isRealLive && this.bridge?.platform === 'web' && this.bridge.element) {
      this.pictureEl.append(this.bridge.element);
    }
    // The sample broadcasts nothing: a still of the programme stands where the video would be.
    if (!this.isRealLive) this.pictureEl.append(this.demoStill = el('img', { alt: '', draggable: 'false', hidden: true }));
    this.el = el('section', { class: 'player is-live' },
      this.pictureEl,
      this.liveCover.el,
      el('header', { class: 'player-top' },
        el('button', { type: 'button', class: 'round player-back', 'aria-label': tr('back'), onclick: () => this.view.app.back() }, icon('back')),
        !this.isRealLive && el('p', { class: 'player-note' }, tr('player.preview'))),
      this.liveErrorBox,
      this.livePlayBtn,
      this.liveBar,
      this.liveNumber.el);
    this.el.addEventListener('mousedown', (event) => { if (event.target.closest('button')) event.preventDefault(); });
    this.el.addEventListener('click', (event) => {
      if (this.liveListPanel?.isOpen && !this.liveListPanel.el.contains(event.target)) this.closeLiveList();
    });
    if (this.view.app.view === 'desktop') {
      this.el.addEventListener('pointermove', (event) => { if (event.pointerType !== 'touch') this.showLiveBar(); });
      this.el.addEventListener('mousemove', () => this.showLiveBar());
    }
    diary.step('play', 'live-play', channel.id);

    const initialLine = routeLine?.list ? lineOf(routeLine.list, routeLine.kind) : lineOfChannel(channel);
    const initialIndex = initialLine.indexOf(channel.id);
    if (initialIndex >= 0) {
      this.channel = initialLine.at(initialIndex) ?? channel;
      this.bindLiveLine(initialLine);
      this.liveIndex = initialIndex;
      this.rememberLivePlace(initialLine, initialIndex, this.channel);
      this.keepLivePlace();
      initialLine.around(initialIndex);
    } else {
      this.liveLine = initialLine;
      this.liveLocating = true;
      this.locateLiveLine(channel, initialLine);
    }

    if (!this.isRealLive && this.channel.fails) this.liveCover.clear();
    else this.liveCover.show(this.channel);
    this.paintChannel();
    this.showLiveBar({ initial: true });
    this.liveClockTimer = setInterval(() => { if (!this.gone) this.onLiveClock(); }, LIVE_CLOCK_MS);
    this.scheduleProgramEnd();

    if (this.isRealLive) {
      this.bindLiveBridge();
      this.bindReturn();
      if (!canPlayLive()) {
        this.failLive(tr('wait.notPlayable.channel'));
      } else {
        this.openLiveChannel(this.channel, 0);
      }
    } else {
      this.tick = setInterval(() => this.second(), 1000);
      if (!this.channel.fails) this.scheduleDemoMove();
    }
  }

  bindLiveLine(line) {
    if (this.liveLine === line && this.liveLineUnsub) return;
    this.liveLineUnsub?.();
    this.liveLine = line;
    this.liveLineUnsub = line ? line.on(() => this.onLiveLineChange()) : null;
  }

  rememberLivePlace(line, index, channel) {
    if (!channel) return;
    this.route.channel = channel.id;
    if (line && index >= 0) {
      this.route.line = { list: line.list, kind: line.kind };
      noteOn(line, index, channel);
    }
  }

  // Writes the whole page's place to the device, so only when a channel really opens: never at every step of a held key.
  keepLivePlace() {
    if (this.view.player === this) this.view.app?.keep?.();
  }

  async locateLiveLine(channel, line) {
    const seq = ++this.liveLineSeq;
    const res = await line.open({ at: channel.id });
    if (this.gone || seq !== this.liveLineSeq) return;
    let foundLine = line;
    let idx = res.ok ? res.index : -1;
    if (idx < 0) {
      const fallback = lineOfChannel(this.channel);
      if (fallback !== line) {
        idx = fallback.indexOf(channel.id);
        if (idx < 0) {
          const res2 = await fallback.open({ at: channel.id });
          if (this.gone || seq !== this.liveLineSeq) return;
          idx = res2.ok ? res2.index : -1;
        }
        if (idx >= 0) foundLine = fallback;
      }
    }
    this.liveLocating = false;
    if (idx < 0) {
      this.livePendingDelta = 0;
      this.liveLine = null;
      this.liveIndex = -1;
      return;
    }
    this.bindLiveLine(foundLine);
    this.liveIndex = idx;
    const card = foundLine.at(idx);
    if (card) this.channel = card;
    const pending = this.livePendingDelta;
    this.livePendingDelta = 0;
    if (pending !== 0 && foundLine.total > 1 && foundLine.step(idx, pending) !== idx) {
      this.zap(pending);
      return;
    }
    this.rememberLivePlace(foundLine, idx, this.channel);
    this.keepLivePlace();
    foundLine.around(idx);
    this.liveCover.update(this.channel);
    this.paintChannel();
    this.scheduleProgramEnd();
    if (this.liveHasMoved) this.scheduleLiveWarm();
  }

  onLiveLineChange() {
    if (this.gone || !this.liveLine) return;
    if (this.liveWaitingIndex !== null) {
      const arrived = this.liveLine.at(this.liveWaitingIndex);
      if (!arrived) return;
      const idx = this.liveWaitingIndex;
      this.liveWaitingIndex = null;
      this.switchLiveChannel(arrived, idx, this.liveLine, { dir: this.liveLastDir, dwell: true });
      return;
    }
    if (this.liveIndex < 0) return;
    let fresh = this.liveLine.at(this.liveIndex);
    if (!fresh || fresh.id !== this.channel?.id) {
      const moved = this.liveLine.indexOf(this.channel?.id);
      if (moved < 0) return;
      this.liveIndex = moved;
      fresh = this.liveLine.at(moved);
      this.rememberLivePlace(this.liveLine, moved, fresh);
    }
    if (!fresh) return;
    this.channel = fresh;
    this.liveCover.update(fresh);
    this.paintChannel();
    this.scheduleProgramEnd();
  }

  scheduleProgramEnd() {
    clearTimeout(this.liveEndTimer);
    this.liveEndTimer = null;
    const endAt = this.channel?.now?.endAt;
    if (!this.channel?.fromService || !Number.isFinite(endAt)) return;
    const wait = endAt - liveNow();
    if (wait <= 0) {
      this.renewIfProgramEnded();
      return;
    }
    if (wait <= 86400000) {
      this.liveEndTimer = setTimeout(() => {
        this.liveEndTimer = null;
        if (!this.gone) this.onLiveClock();
      }, wait + 100);
    }
  }

  onLiveClock() {
    this.paintChannel();
    this.renewIfProgramEnded();
  }

  renewIfProgramEnded() {
    if (this.gone || !this.liveLine || this.liveIndex < 0 || this.liveWaitingIndex !== null) return;
    const endAt = this.channel?.now?.endAt;
    if (!this.channel?.fromService || !Number.isFinite(endAt) || liveNow() < endAt) return;
    const now = Date.now();
    if (now - this.liveLastRenewAt < LIVE_RENEW_MS) return;
    this.liveLastRenewAt = now;
    this.liveLine.renew(this.liveIndex, this.liveIndex + 1);
  }

  liveNeighbours() {
    const line = this.liveLine;
    if (!line || this.liveIndex < 0 || !line.total || line.total <= 1) return [];
    return [line.at(line.step(this.liveIndex, 1)), line.at(line.step(this.liveIndex, -1))].filter(Boolean);
  }

  warmDirection(dir) {
    const line = this.liveLine;
    if (!line || this.liveIndex < 0 || !line.total || line.total <= 1) return;
    this.liveCover.warm([line.at(line.step(this.liveIndex, dir)), line.at(line.step(this.liveIndex, dir * 2))].filter(Boolean));
  }

  scheduleLiveWarm() {
    if (!this.liveLine || this.liveIndex < 0 || !this.livePlaying) return;
    this.liveCover.scheduleWarm(() => this.liveNeighbours(), { canWarm: () => !this.gone && this.livePlaying });
  }

  onLiveMoving() {
    if (!this.liveHasMoved) this.liveMovedAt = Date.now();
    this.liveHasMoved = true;
    this.livePlaying = true;
    this.liveCover.reveal();
    this.scheduleLiveWarm();
    this.scheduleLiveBarHide();
  }

  scheduleDemoMove() {
    clearTimeout(this.demoMoveTimer);
    this.demoMoveTimer = setTimeout(() => {
      this.demoMoveTimer = null;
      if (this.gone || this.channel?.fails) return;
      const picture = livePicture(this.channel, 'l');
      this.demoStill.hidden = !picture;
      if (picture) this.demoStill.src = picture;
      this.onLiveMoving();
    }, DEMO_MOVE_MS);
  }

  resetLiveWatchTimer() {
    clearTimeout(this.liveWatchTimer);
    this.liveWatchTimer = null;
    this.livePlayingSince = null;
    this.liveWatchedMs = 0;
    this.liveWatchedSent = false;
  }

  pauseLiveWatchTimer() {
    clearTimeout(this.liveWatchTimer);
    this.liveWatchTimer = null;
    if (this.livePlayingSince !== null) {
      this.liveWatchedMs += Math.max(0, Date.now() - this.livePlayingSince);
      this.livePlayingSince = null;
    }
  }

  resumeLiveWatchTimer() {
    if (!this.isRealLive || this.gone || this.liveWatchedSent || this.livePlayingSince !== null) return;
    const remaining = Math.max(0, LIVE_WATCHED_MS - this.liveWatchedMs);
    const channelId = this.channel?.id;
    const seq = this.liveSeq;
    this.livePlayingSince = Date.now();
    this.liveWatchTimer = setTimeout(() => {
      this.liveWatchTimer = null;
      this.livePlayingSince = null;
      this.liveWatchedMs = LIVE_WATCHED_MS;
      if (this.gone || this.liveWatchedSent || seq !== this.liveSeq || this.channel?.id !== channelId) return;
      this.liveWatchedSent = true;
      const profileId = store.profileId;
      store.watchChannel(channelId);
      if (profileId) {
        // Forget cached "mine" so the next browse sees the newly watched channel without touching this.liveLine while zapping.
        forgetMine(profileId);
        source.liveWatched(profileId, channelId).then(() => forgetMine(profileId), () => {});
      }
    }, remaining);
  }

  bindLiveBridge() {
    this.unbindBridge();
    if (!this.bridge || typeof this.bridge.on !== 'function') return;
    // Ignore late news from the previous channel until loadInPlayer() has handed over the new address.
    const isCurrent = () => !this.gone && this.liveActiveSeq === this.liveSeq;
    this.bridgeUnsubs = [
      this.bridge.on('state', ({ state } = {}) => {
        if (!isCurrent()) return;
        if (state === 'buffering') {
          this.livePlaying = false;
          this.liveCover.stopWarm();
          this.pauseLiveWatchTimer();
          if (this.liveHasMoved && this.stallAt === null) {
            this.stallAt = Date.now();
            this.stallEntry = diary.play({ play: this.channel?.id ?? null, event: 'stall', ms: 0 });
          }
          return;
        }
        if (state === 'playing') {
          clearTimeout(this.liveStartTimer);
          this.liveStartTimer = null;
          this.letGoOfStart();
          this.liveFailed = false;
          if (!this.firstPictureSent) {
            this.firstPictureSent = true;
            diary.play({ play: this.channel?.id ?? null, event: 'first_picture', ms: Date.now() - this.streamOpenAt });
          }
          if (this.stallAt !== null) {
            const stallMs = Date.now() - this.stallAt;
            diary.updatePlayMs(this.stallEntry, stallMs);
            diary.play({ play: this.channel?.id ?? null, event: 'resumed', ms: stallMs });
            this.stallAt = null;
            this.stallEntry = null;
          }
          this.hideLiveError();
          this.el.classList.remove('is-failed');
          this.livePlayBtn.hidden = true;
          setVideoBackdrop(true);
          this.onLiveMoving();
          this.resumeLiveWatchTimer();
        } else {
          this.livePlaying = false;
          this.liveCover.stopWarm();
          this.pauseLiveWatchTimer();
        }
        this.livePlayBtn.hidden = state !== 'paused' || !this.liveHasMoved;
        if (!this.livePlayBtn.hidden) this.showLiveBar();
        if (state === 'paused' && !this.liveHasMoved) this.holdStart();
      }),
      this.bridge.on('error', (p) => {
        if (!isCurrent()) return;
        if (p?.code === 'AUTOPLAY_BLOCKED') {
          this.waitForPress();
          return;
        }
        this.livePlaying = false;
        this.liveCover.stopWarm();
        this.finishStall();
        diary.play({ play: this.channel?.id ?? null, event: 'file_failed', code: failureWords(p, 'LIVE_ERROR') });
        this.pauseLiveWatchTimer();
        this.onLiveFailure();
      }),
      this.bridge.on('ended', () => {
        if (!isCurrent()) return;
        this.livePlaying = false;
        this.liveCover.stopWarm();
        this.finishStall();
        diary.play({ play: this.channel?.id ?? null, event: 'file_failed', code: 'LIVE_ENDED' });
        this.pauseLiveWatchTimer();
        // A line without a picture is no error to the player: it is a short black clip that ends.
        this.onLiveFailure({ isEmpty: true });
      }),
    ];
  }

  // A browser starts nothing with sound before somebody touched the page, such as after a refresh. Nothing is wrong with the channel.
  waitForPress() {
    clearTimeout(this.liveStartTimer);
    this.liveStartTimer = null;
    this.liveActiveSeq = null;
    this.bridge.stop();
    this.showLivePlay();
  }

  // A channel that stands still before it had a picture: the button takes the place of the big number.
  showLivePlay() {
    this.liveNumber.hide();
    this.livePlayBtn.hidden = false;
    this.showLiveBar();
  }

  hideLiveError() {
    this.liveErrorBox.hidden = true;
    this.liveError.hidden = true;
    this.liveError.textContent = '';
    this.liveErrorActions.hidden = true;
    this.liveErrorActions.replaceChildren();
    this.liveTroubleBtn = null;
  }

  showLiveError(message) {
    this.liveErrorBox.hidden = false;
    this.liveError.hidden = false;
    this.liveError.textContent = message;
    if (!this.liveTroubleBtn) {
      this.liveTroubleBtn = troubleButton({ screen: 'live-play', words: message, className: 'btn-text' });
      this.liveErrorActions.replaceChildren(this.liveTroubleBtn);
      if (this.view.app.view === 'tv') {
        this.liveTroubleBtn.classList.add('is-focus');
        this.liveTroubleBtn.focus({ preventScroll: true });
      }
    }
    this.liveErrorActions.hidden = false;
  }

  failLive(message) {
    clearTimeout(this.liveStartTimer);
    clearTimeout(this.zapTimer);
    clearTimeout(this.liveAfterOpenTimer);
    this.liveStartTimer = this.zapTimer = this.liveAfterOpenTimer = null;
    this.liveActiveSeq = null;
    this.livePlaying = false;
    this.pauseLiveWatchTimer();
    this.finishStall();
    this.liveCover.clear();
    this.liveFailed = true;
    this.liveErrorText = message;
    this.el.classList.add('is-failed');
    this.showLiveError(message);
    this.showLiveBar();
    setVideoBackdrop(false);
  }

  async openLiveChannel(channel, sourceIndex = 0, { dir = 0, keepAfter = false, isAgain = false, isEmpty = false } = {}) {
    clearTimeout(this.liveStartTimer);
    clearTimeout(this.liveAfterOpenTimer);
    this.liveStartTimer = this.liveAfterOpenTimer = null;
    this.pauseLiveWatchTimer();
    this.finishStall();
    // Always stop the old channel before opening the next (single-connection providers).
    const seq = ++this.liveSeq;
    this.liveActiveSeq = null;
    this.livePlaying = false;
    this.liveCover.stopWarm();
    this.bridge?.stop();
    setVideoBackdrop(false);
    this.liveSource = sourceIndex;
    if (sourceIndex === 0) this.liveSources = Math.max(1, channel.sources || 1);
    if (!isAgain) {
      this.liveTried = [];
      this.liveSearchAt = Date.now();
    }
    this.liveWay = null;
    this.liveFailed = false;
    this.liveErrorText = '';
    this.streamOpenAt = Date.now();
    this.firstPictureSent = false;
    this.letGoOfStart();
    this.liveHasMoved = false;
    this.hideLiveError();
    this.livePlayBtn.hidden = true;
    this.liveWords = null;
    this.el.classList.remove('is-failed');

    let afterDone = !keepAfter && !dir;
    const finishAfterOpen = ({ warm = true } = {}) => {
      if (afterDone || this.gone || seq !== this.liveSeq) return;
      afterDone = true;
      clearTimeout(this.liveAfterOpenTimer);
      this.liveAfterOpenTimer = null;
      if (keepAfter) this.keepLivePlace();
      if (warm && dir) this.warmDirection(dir);
    };

    // Ask for the stream first; write the place down and warm the next two only after /play answers (or 1 s later).
    const req = source.livePlay(store.profileId, channel.id, { source: sourceIndex, tried: this.liveTried, isEmpty });
    if (!afterDone) {
      this.liveAfterOpenTimer = setTimeout(() => {
        this.liveAfterOpenTimer = null;
        finishAfterOpen();
      }, LIVE_KEEP_WAIT_MS);
    }

    const res = await req;
    if (this.gone || seq !== this.liveSeq) return;
    const rawStream = res.data?.stream;
    const safe = safePlayUrl(rawStream);
    if (!res.ok || !safe) {
      if (res.notFound) {
        if (source.can('lists') && this.liveLine && this.liveIndex >= 0) this.liveLine.renew(this.liveIndex, this.liveIndex + 1);
        else source.live(store.profileId); // C.6: refresh quietly if channel disappeared
      }
      if (!res.notFound && !this.liveTried.length && sourceIndex + 1 < this.liveSources) {
        finishAfterOpen();
        this.openLiveChannel(this.channel, sourceIndex + 1, { isAgain: true });
        return;
      }
      finishAfterOpen({ warm: false });
      this.failLive(res.ok && rawStream && !safe ? tr('player.broken') : tr('live.failed'));
      return;
    }
    this.liveSource = res.data.source;
    this.liveSources = res.data.sources;
    this.liveWay = res.data.way;
    if (!this.channel.name && res.data.name) {
      this.channel.name = res.data.name;
      this.liveCover.update(this.channel);
      this.paintChannel();
    }
    if (this.bridge) {
      if (this.view.hasKeyboard) {
        this.bridge.setVolume?.(store.player.volume);
        this.bridge.setMuted?.(store.player.muted);
      }
      this.liveWords = this.cardWords();
      this.liveActiveSeq = seq;
      if (loadInPlayer(this.bridge, { url: safe, isLive: true, autoplay: true, ...this.liveWords })) {
        // Start the first-picture timeout only once the new address is in the player.
        if (!this.gone && seq === this.liveSeq && !this.liveHasMoved) {
          this.liveStartTimer = setTimeout(() => {
            if (this.gone || seq !== this.liveSeq || this.liveActiveSeq !== seq) return;
            diary.play({ play: this.channel?.id ?? null, event: 'file_failed', ms: LIVE_START_TIMEOUT_MS, code: 'START_TIMEOUT' });
            this.onLiveFailure();
          }, LIVE_START_TIMEOUT_MS);
        }
      } else {
        this.liveActiveSeq = null;
      }
    }
    finishAfterOpen();
  }

  // A channel often has more than one line. Each is tried once, and never longer in all than anybody waits for a channel.
  onLiveFailure({ isEmpty = false } = {}) {
    const isPaused = !this.livePlayBtn.hidden;
    clearTimeout(this.liveStartTimer);
    this.liveStartTimer = null;
    this.liveActiveSeq = null;
    this.livePlaying = false;
    this.liveCover.stopWarm();
    this.bridge?.stop();
    setVideoBackdrop(false);
    if (isPaused) { // somebody stopped it, so nothing may begin to talk by itself
      this.failLive(tr('live.failed'));
      return;
    }
    if (this.liveHasMoved && Date.now() - this.liveMovedAt >= LIVE_STEADY_MS) {
      this.liveCover.show(this.channel);
      this.openLiveChannel(this.channel);
      return;
    }
    if (this.liveWay !== null && Date.now() - this.liveSearchAt < LIVE_SEARCH_MS) {
      this.liveTried.push({ source: this.liveSource, way: this.liveWay });
      this.openLiveChannel(this.channel, 0, { isAgain: true, isEmpty });
      return;
    }
    if (this.liveWay === null && this.liveSource + 1 < this.liveSources) {
      this.openLiveChannel(this.channel, this.liveSource + 1, { isAgain: true });
      return;
    }
    this.failLive(tr('live.failed'));
  }

  paintChannel() {
    const c = this.channel;
    const now = new Date();
    const p = this.liveBarView.paint(c, now);
    const failed = this.isRealLive ? this.liveFailed : Boolean(c.fails);
    this.el.classList.toggle('is-failed', failed);
    if (failed) this.showLiveError(this.liveErrorText || tr('live.failed'));
    else this.hideLiveError();
    if (this.liveWords && this.liveWords.line !== p?.now && !failed) {
      this.liveWords = this.cardWords();
      describeInPlayer(this.bridge, { ...this.liveWords, isLive: true });
    }
  }

  scheduleLiveBarHide() {
    clearTimeout(this.barTimer);
    this.barTimer = null;
    if (this.gone || !this.liveHasMoved) return;
    if (this.isRealLive ? this.liveFailed : this.channel.fails) return;
    if (!this.livePlayBtn.hidden) return;
    if (this.liveListPanel?.isOpen) return;
    this.barTimer = setTimeout(() => {
      this.barTimer = null;
      this.el.classList.add('is-bar-hidden');
    }, LIVE_BAR_MS);
  }

  // While the list of channels lies over the picture the bar stays away: one would shine through the other.
  showLiveBar({ initial = false } = {}) {
    clearTimeout(this.barTimer);
    this.barTimer = null;
    if (this.liveListPanel?.isOpen) return;
    const wasHidden = this.el.classList.contains('is-bar-hidden');
    this.el.classList.remove('is-bar-hidden');
    if (initial || wasHidden) riseIn(this.liveBar, { duration: TIME.arrive });
    this.scheduleLiveBarHide();
  }

  openLiveList() {
    if (this.view.app.view === 'phone') return;
    if (this.liveListPanel?.isOpen) return;
    if (!this.liveLine || !this.liveLine.total) { this.showLiveBar(); return; }
    const at = this.liveWaitingIndex !== null
      ? Math.max(0, this.liveLine.indexOf(this.channel.id))
      : Math.max(0, this.liveIndex);
    if (document.activeElement && this.el.contains(document.activeElement)) document.activeElement.blur();
    this.liveListPanel = new LiveList({
      view: this.view.app.view,
      line: this.liveLine,
      currentIndex: at,
      currentId: this.channel.id,
      onPick: (index, card) => {
        this.liveListPanel = null;
        this.switchLiveChannel(card, index, this.liveLine, { dir: 0, dwell: false });
      },
      onClose: () => {
        this.liveListPanel = null;
        this.liveNumber?.cancel();
        // Back to the bare picture, unless it stands still or has not come yet.
        if (!this.liveHasMoved || !this.livePlayBtn.hidden) this.showLiveBar();
      },
    });
    this.el.append(this.liveListPanel.el);
    clearTimeout(this.barTimer);
    this.barTimer = null;
    this.el.classList.add('is-bar-hidden');
  }

  closeLiveList() {
    if (!this.liveListPanel?.isOpen) return;
    this.liveListPanel.close();
  }

  toggleLiveList() {
    if (this.liveListPanel?.isOpen) this.closeLiveList();
    else this.openLiveList();
  }

  jumpToFound(found) {
    if (this.gone || !found?.channel || !found?.line) return;
    this.closeLiveList();
    this.liveLineSeq += 1;
    this.liveLocating = false;
    this.livePendingDelta = 0;
    this.liveWaitingIndex = null;
    const { line, index, channel } = found;
    this.bindLiveLine(line);
    this.liveIndex = index;
    line.around(index);
    if (channel.id === this.channel?.id && !(this.isRealLive ? this.liveFailed : this.channel.fails)) {
      this.channel = channel;
      this.rememberLivePlace(line, index, channel);
      this.keepLivePlace();
      this.paintChannel();
      this.showLiveBar();
      this.scheduleProgramEnd();
      return;
    }
    this.switchLiveChannel(channel, index, line, { dir: 0, dwell: false });
  }

  switchLiveChannel(card, index, line, { dir = 0, dwell = false } = {}) {
    this.liveNumber?.cancel();
    this.bindLiveLine(line);
    this.liveIndex = index;
    this.liveWaitingIndex = null;
    this.channel = card;
    this.rememberLivePlace(line, index, card);
    this.watchedS = 0;
    this.recorded = false;
    this.resetLiveWatchTimer();
    this.liveSource = 0;
    this.liveSources = Math.max(1, card.sources || 1);
    this.liveFailed = false;
    this.liveErrorText = '';
    this.liveHasMoved = false;
    this.livePlaying = false;
    this.liveWords = null;
    this.livePlayBtn.hidden = true;
    this.hideLiveError();
    this.el.classList.remove('is-failed');
    clearTimeout(this.zapTimer);
    clearTimeout(this.demoMoveTimer);
    clearTimeout(this.liveStartTimer);
    clearTimeout(this.liveAfterOpenTimer);
    clearTimeout(this.liveEndTimer);
    this.zapTimer = this.demoMoveTimer = this.liveStartTimer = this.liveAfterOpenTimer = this.liveEndTimer = null;
    this.liveCover.stopWarm();

    if (this.isRealLive) {
      // Stop the old channel at once before waiting or opening the new one.
      this.liveSeq += 1;
      this.liveActiveSeq = null;
      this.bridge?.stop();
      setVideoBackdrop(false);
    }

    if (!this.isRealLive && card.fails) {
      this.liveCover.clear();
      this.paintChannel();
      this.showLiveBar();
      return;
    }

    this.liveCover.show(card, { defer: dwell });
    this.paintChannel();
    this.showLiveBar();
    this.scheduleProgramEnd();

    if (this.isRealLive) {
      if (!canPlayLive()) {
        this.keepLivePlace();
        this.failLive(tr('wait.notPlayable.channel'));
      } else if (dwell) {
        this.zapTimer = setTimeout(() => {
          this.zapTimer = null;
          if (this.gone) return;
          this.openLiveChannel(this.channel, 0, { dir, keepAfter: true });
        }, ZAP_DWELL_MS);
      } else {
        this.openLiveChannel(this.channel, 0, { dir, keepAfter: true });
      }
    } else if (dwell) {
      this.zapTimer = setTimeout(() => {
        this.zapTimer = null;
        if (this.gone) return;
        this.keepLivePlace();
        if (dir) this.warmDirection(dir);
        this.scheduleDemoMove();
      }, ZAP_DWELL_MS);
    } else {
      this.keepLivePlace();
      this.scheduleDemoMove();
    }
  }

  zap(delta) {
    this.liveNumber?.cancel();
    if (this.liveLocating) {
      this.livePendingDelta += delta;
      this.liveLastDir = delta > 0 ? 1 : -1;
      return;
    }
    if (!this.liveLine || this.liveIndex < 0 || !this.liveLine.total || this.liveLine.total <= 1) return;
    const nextIndex = this.liveLine.step(this.liveIndex, delta);
    if (this.liveWaitingIndex === null && nextIndex === this.liveIndex) return;
    const dir = delta > 0 ? 1 : -1;
    this.liveIndex = nextIndex;
    this.liveLastDir = dir;
    this.liveLine.around(nextIndex);
    const next = this.liveLine.at(nextIndex);
    if (!next) {
      this.liveWaitingIndex = nextIndex;
      clearTimeout(this.zapTimer);
      clearTimeout(this.demoMoveTimer);
      this.zapTimer = this.demoMoveTimer = null;
      return;
    }
    this.switchLiveChannel(next, nextIndex, this.liveLine, { dir, dwell: true });
  }

  // Timeline and bar ---------------------------------------------------------

  rebuildParts(total) {
    const prevSkipped = this.parts?.skipped;
    const prevWanted = this.parts?.wanted;
    this.parts = new Parts(this.route, total, {
      begun: this.session ? this.session.watchedBefore : store.hasBegun(this.route),
      parts: this.session ? this.session.parts : null,
      skipped: prevSkipped,
      wanted: prevWanted,
    });
    this.over = this.parts.over;
    this.rebuildTrackPieces();
  }

  rebuildTrackPieces() {
    if (!this.trackEl || !this.total) return;
    for (const old of this.trackEl.querySelectorAll('.player-piece')) old.remove();
    this.pieces = this.parts.pieces.map((piece) => {
      const fill = el('i');
      const node = el('span', { class: 'player-piece' }, fill);
      const share = (sec) => `${(sec / this.total) * 100}%`;
      node.style.left = share(piece.start);
      node.style.width = `calc(${share(piece.end - piece.start)} - ${piece.end < this.total ? GAP : 0}px)`;
      this.knob.before(node);
      return { ...piece, fill };
    });
    if (this.range) this.range.setAttribute('max', Math.round(this.total));
    this.paint();
  }

  // Each part is a piece of its own, with a small gap between them.
  makeLine() {
    this.left = el('span', { class: 'player-time' });
    this.right = el('span', { class: 'player-time' });
    this.part = el('span', { class: 'player-part' });
    this.pieces = this.parts.pieces.map((piece) => {
      const fill = el('i');
      const node = el('span', { class: 'player-piece' }, fill);
      const share = (sec) => `${(sec / this.total) * 100}%`;
      node.style.left = share(piece.start);
      node.style.width = `calc(${share(piece.end - piece.start)} - ${piece.end < this.total ? GAP : 0}px)`;
      return { ...piece, fill };
    });
    this.dragAt = null;
    this.range = el('input', { type: 'range', class: 'player-range', min: 0, max: Math.round(this.total), step: 1, tabindex: '-1', 'aria-label': tr('player.position'),
      oninput: () => this.dragTo(Number(this.range.value)),
      onchange: () => this.drop(),
      // The browser says nothing of a change when the finger ends on the second where it began.
      onpointerup: () => this.drop(),
      onpointercancel: () => this.drop(),
      onpointermove: (event) => this.pointAt(event),
      onpointerleave: ({ pointerType }) => { if (pointerType !== 'touch') this.scene.hide(); } }); // a finger leaves when it is lifted
    this.knob = el('span', { class: 'player-knob' });
    // On a TV the time stands at the start of the line already.
    this.scene = new SceneCard({ isTimeEnough: this.view.app.view !== 'tv', onThere: (isThere) => this.el.classList.toggle('has-scene', isThere) });
    this.trackEl = el('div', { class: 'player-track' }, this.pieces.map((p) => p.fill.parentNode), this.knob, this.scene.el, this.range);
    return el('div', { class: 'player-line' }, this.part, this.left, this.trackEl, this.right);
  }

  makeMiddle() {
    const skipBtn = (dir, name) => el('button', {
      type: 'button',
      class: `player-middle-btn player-middle-skip player-middle-${name}`,
      'aria-label': tr(dir > 0 ? 'player.jumpForward' : 'player.jumpBack', { time: formatJump(STEP) }),
      onclick: (event) => { event.stopPropagation(); this.clearTap(); this.seek(dir * STEP); },
    }, jumpChevrons(dir), el('span', { class: 'player-middle-num', 'aria-hidden': 'true' }, String(STEP)));
    this.back10Btn = skipBtn(-1, 'back');
    this.toggle = el('button', {
      type: 'button',
      class: 'player-middle-btn player-toggle',
      onclick: (event) => { event.stopPropagation(); this.clearTap(); this.pause(); },
    });
    this.forward10Btn = skipBtn(1, 'forward');
    return el('div', { class: 'player-middle' }, this.back10Btn, this.toggle, this.forward10Btn);
  }

  nextTarget() {
    if (!this.route.s) return null;
    if (this.isReal && keep.isOffline()) {
      if (this.next && keep.playable(this.next)) return { route: this.next, info: this.nextInfo };
      return keep.nextKeptEpisode(this.route);
    }
    return this.next ? { route: this.next, info: this.nextInfo } : null;
  }

  prevTarget() {
    if (!this.route.s) return null;
    if (!this.isReal) return previousEpisode(this.route);
    if (keep.isOffline()) return keep.prevKeptEpisode(this.route)?.route ?? null;
    return this.route.e > 1 ? { name: 'play', id: this.route.id, s: this.route.s, e: this.route.e - 1 } : null;
  }

  syncEpisodeButtons() {
    if (!this.route.s) return;
    let changed = false;
    const sync = (btn, has) => {
      if (!btn) return;
      const was = btn.hasAttribute('disabled');
      if (has && was) { btn.removeAttribute('disabled'); changed = true; }
      else if (!has && !was) { btn.setAttribute('disabled', ''); changed = true; }
    };
    sync(this.prevBtn, Boolean(this.prevTarget()));
    sync(this.nextBtn, Boolean(this.nextTarget()));
    if (changed) this.refreshBarButtons();
    this.syncCard();
  }

  // The line dropped while the next episode was being announced: announce the one that can be played now, or nothing.
  syncCard() {
    if (!this.card) return;
    const next = this.nextTarget()?.route;
    const shown = this.card.route;
    if (next && shown && next.id === shown.id && next.s === shown.s && next.e === shown.e) return;
    this.closeCard();
    this.checkEnd({ ended: this.endedSent });
  }

  makeBar() {
    const { hasKeyboard } = this.view;
    const isPhone = this.view.app.view === 'phone';
    const props = { tabindex: hasKeyboard ? null : '-1' };
    const round = (name, more) => el('button', { type: 'button', class: `round player-${name}`, ...props, ...more });
    this.prevBtn = this.route.s ? (() => {
      const node = round('previous', {
        'aria-label': tr('player.previous'),
        title: hasKeyboard && tr('player.previous'),
        disabled: !this.prevTarget(),
        onclick: () => { const prev = this.prevTarget(); if (prev) playInstead(this.view, prev); },
      });
      node.append(icon('previous'));
      return node;
    })() : null;
    this.nextBtn = this.route.s ? (() => {
      const node = round('following', {
        'aria-label': tr('player.next'),
        title: hasKeyboard && tr('player.next'),
        disabled: !this.nextTarget(),
        onclick: () => { const next = this.nextTarget()?.route; if (next) playInstead(this.view, next); },
      });
      node.append(icon('following'));
      return node;
    })() : null;
    if (!isPhone) this.toggle = round('toggle', { onclick: () => this.pause() });
    const left = isPhone
      ? (this.route.s ? [this.prevBtn, this.nextBtn] : [])
      : (this.route.s ? [this.prevBtn, this.toggle, this.nextBtn] : [this.toggle]);
    const menu = (id, label, iconName) => {
      const text = tr(label);
      return el('button', {
        type: 'button',
        class: `btn btn-text player-opener player-${id}`,
        'aria-label': text,
        'aria-haspopup': 'dialog',
        ...props,
        onclick: () => this.openPanel(id),
      },
      !isPhone && el('span', { class: 'player-opener-word', 'aria-hidden': 'true' },
        el('span', { class: 'player-opener-clip' }, el('span', { class: 'player-opener-text' }, text))),
      icon(iconName));
    };
    this.openers = this.title ? { languages: menu('languages', 'player.languages', 'subtitles'), quality: menu('quality', 'quality.title', 'quality') } : {};
    this.barEl = el('div', { class: 'player-bar' }, el('div', { class: 'player-left' }, left), el('p', { class: 'player-say', role: 'status' }),
      el('div', { class: 'player-right' }, Object.values(this.openers), hasKeyboard && this.makeTools()));
    this.refreshBarButtons();
    return this.barEl;
  }

  refreshBarButtons() {
    this.buttons = [...this.barEl.querySelectorAll('button')].filter((b) => !b.hasAttribute('disabled'));
  }

  // For mouse and keyboard: the sound and the full screen, with the keys M and F. TVs and phones have buttons of their own for the sound.
  makeTools() {
    const tool = (key) => el('button', { type: 'button', class: 'round player-tool', onclick: () => this.key(key) });
    this.tools = { mute: tool('mute'), full: tool('full') };
    this.loud = el('input', { type: 'range', class: 'player-volume', min: 0, max: 100, step: 5, 'aria-label': tr('player.sound'),
      oninput: () => {
        Object.assign(store.player, { muted: false, volume: Number(this.loud.value) / 100 });
        this.bridge?.setMuted?.(false);
        this.bridge?.setVolume?.(store.player.volume);
        this.say(this.loudness);
      } });
    return [this.tools.mute, this.loud, this.tools.full];
  }

  paintTools() {
    if (!this.tools) return;
    const { muted, volume } = store.player;
    const silent = muted || volume === 0;
    for (const [node, name, label] of [[this.tools.mute, silent ? 'silent' : 'sound', tr(silent ? 'player.unmute' : 'player.mute')], [this.tools.full, 'full', tr('player.full')]]) {
      node.replaceChildren(icon(name));
      node.setAttribute('aria-label', label);
      node.setAttribute('title', label);
    }
    this.loud.value = muted ? 0 : Math.round(volume * 100);
  }

  // Says something small in the bar for a moment. While it changes to another file, that is what it says.
  say(text, ms = SAY_MS) {
    const line = this.el.querySelector('.player-say');
    if (!line) return;
    line.textContent = text;
    clearTimeout(this.quiet);
    this.quiet = setTimeout(() => { line.textContent = this.coming ? tr('quality.switching') : ''; }, ms);
    this.paintTools();
  }

  mute() {
    const { player } = store;
    player.muted = !player.muted;
    this.bridge?.setMuted?.(player.muted);
    this.say(player.muted ? tr('player.muted') : this.loudness);
  }

  get loudness() { return tr('player.volume', { percent: Math.round(store.player.volume * 100) }); }

  volume(delta) {
    const { player } = store;
    player.muted = false;
    player.volume = Math.max(0, Math.min(1, Math.round((player.volume + delta) * 100) / 100));
    this.bridge?.setMuted?.(false);
    this.bridge?.setVolume?.(player.volume);
    this.say(this.loudness);
  }

  full() {
    if (document.fullscreenElement) document.exitFullscreen();
    else this.view.el.parentNode.requestFullscreen?.().catch(() => this.say(tr('player.noFull')));
  }

  // Picture click and phone taps -------------------------------------------------

  onPictureClick(event) {
    if (this.panel) { this.closePanel(); return; }
    if (this.view.app.view === 'phone') { this.onPhonePictureTap(event); return; }
    this.pause();
  }

  toggleControls() {
    if (this.el.classList.contains('is-quiet')) {
      this.el.classList.remove('is-quiet');
      if (this.isReal) this.scheduleQuiet();
    } else {
      clearTimeout(this.quietTimer);
      this.el.classList.add('is-quiet');
    }
  }

  clearTap() {
    clearTimeout(this.tapPendingTimer);
    clearTimeout(this.tapSkipTimer);
    this.tapPendingTimer = null;
    this.tapPendingZone = 0;
    this.tapSkipTimer = null;
    this.tapSkipZone = 0;
  }

  onPhonePictureTap(event) {
    const rect = this.pictureEl.getBoundingClientRect?.();
    const width = rect && rect.width > 0 ? rect.width : (globalThis.innerWidth || 0);
    const left = rect ? rect.left : 0;
    const x = Number.isFinite(event?.clientX) ? event.clientX - left : width / 2;
    const zone = width > 0 ? (x < width / 3 ? -1 : x > (width * 2) / 3 ? 1 : 0) : 0;
    if (zone === 0) {
      this.clearTap();
      this.toggleControls();
      return;
    }
    if (this.tapSkipTimer && this.tapSkipZone === zone) {
      this.seek(zone * STEP, { wake: false });
      clearTimeout(this.tapSkipTimer);
      this.tapSkipTimer = setTimeout(() => { this.tapSkipTimer = null; this.tapSkipZone = 0; }, JUMP_CHAIN_MS);
      return;
    }
    if (this.tapPendingTimer && this.tapPendingZone === zone) {
      clearTimeout(this.tapPendingTimer);
      this.tapPendingTimer = null;
      this.tapPendingZone = 0;
      this.seek(zone * STEP, { wake: false });
      this.tapSkipZone = zone;
      this.tapSkipTimer = setTimeout(() => { this.tapSkipTimer = null; this.tapSkipZone = 0; }, JUMP_CHAIN_MS);
      return;
    }
    this.clearTap();
    this.tapPendingZone = zone;
    this.tapPendingTimer = setTimeout(() => {
      this.tapPendingTimer = null;
      this.tapPendingZone = 0;
      this.toggleControls();
    }, TAP_DOUBLE_MS);
  }

  // Time -------------------------------------------------------------------------

  pause() {
    if (this.waitingToPlay) {
      this.waitingToPlay = false;
      this.el.classList.remove('is-waiting');
      this.paused = false;
      this.paint();
      if (this.isKept) this.startKept();
      else this.startReal({ refresh: false });
      return;
    }
    this.justSwappedPaused = false;
    this.paused = !this.paused;
    if (this.isReal) {
      this.letGoOfStart();
      if (!this.paused && this.el.classList.contains('is-opening')) {
        this.streamOpenAt = Date.now();
        if (this.isFileOpen) this.watchStart();
      }
      if (this.paused) this.bridge?.pause(); else this.bridge?.play();
      this.wakeControls({ hold: this.paused });
    }
    this.paint();
  }

  goTo(at) {
    this.jumpedAt = Date.now();
    if (!this.total) return;
    if (this.waitingToPlay) { this.pendingAt = 0; this.asksPlace = false; this.isPlaceChosen = true; }
    // Quick presses are one jump: the film may still be where the first of them began.
    this.jump = { began: this.jump?.began ?? this.at, from: this.at };
    this.at = Math.max(0, Math.min(this.total, at));
    if (this.isReal && !this.waitingToPlay) this.bridge?.seek(this.at);
    this.paint();
    this.paintEnds({ force: true });
    this.renderExternalCue();
    this.checkEnd();
  }

  // Somebody moved it by hand. The name of the part they are in shows for a moment.
  moveTo(at, { wake = true } = {}) {
    if (!this.total) return;
    if (wake) this.wakeControls();
    const from = this.at;
    this.goTo(at);
    this.parts.landed(from, this.at);
    this.paintEnds({ force: true });
    this.rest = REST_S;
    const part = this.parts.at(this.at);
    this.part.textContent = part ? tr(`part.${part.kind}`) : '';
    clearTimeout(this.naming);
    this.naming = setTimeout(() => { this.part.textContent = ''; }, SAY_MS);
    this.paintOffer();
  }

  // While a finger or the mouse holds the knob only the line moves. The film goes there when it lets go.
  dragTo(at) {
    if (!this.total) return;
    this.wakeControls({ hold: true });
    this.dragAt = Math.max(0, Math.min(this.total, at));
    this.lookAt(this.dragAt);
    this.paint();
  }

  drop() {
    if (this.dragAt === null) return;
    const at = this.dragAt;
    this.dragAt = null;
    this.moveTo(at);
    this.sceneTimer = setTimeout(() => this.letSceneGo(), DROP_HOLD_MS);
  }

  // The mouse over the line. The browser's own knob keeps half its width from both ends.
  pointAt({ pointerType, clientX }) {
    if (pointerType === 'touch' || this.dragAt !== null || !this.total) return;
    const { left, width } = this.range.getBoundingClientRect();
    this.lookAt(Math.max(0, Math.min(1, (clientX - left - THUMB / 2) / (width - THUMB))) * this.total);
  }

  lookAt(at) {
    clearTimeout(this.sceneTimer);
    this.isSceneWaiting = false;
    this.scene.show({ base: this.session?.scenes ?? null, at, words: clock(at, this.total), share: at / this.total });
  }

  // The film was sent somewhere. While it still loads there the small picture says what is coming.
  letSceneGo() {
    if (this.dragAt !== null) return;
    this.isSceneWaiting = this.stallAt !== null;
    if (!this.isSceneWaiting) this.scene.hide();
  }

  seek(delta, { wake = true } = {}) {
    if (!this.total) return;
    const before = this.at;
    this.moveTo(this.at + delta, { wake });
    this.showJump(delta > 0 ? 1 : -1, Math.abs(this.at - before));
  }

  showJump(dir, moved) {
    if (!this.jumpEl) return;
    const sameChain = Boolean(this.jumpChainTimer) && this.jumpDir === dir;
    if (moved <= 0 && !sameChain) return;
    const wasHidden = this.jumpEl.hidden || Boolean(this.jumpHideTimer);
    const changedSide = !sameChain;
    if (sameChain) this.jumpTotal += moved;
    else { this.jumpDir = dir; this.jumpTotal = moved; }
    if (this.jumpTotal <= 0) return;

    clearTimeout(this.jumpHideTimer);
    this.jumpHideTimer = null;
    clearTimeout(this.jumpHoldTimer);

    // On a phone the card is for the finger on the line: here it would lie over the buttons that are being pressed.
    if (this.view.app.view !== 'phone') this.lookAt(this.at);
    const label = formatJump(this.jumpTotal);
    this.jumpWords.textContent = tr(dir > 0 ? 'player.jumpForward' : 'player.jumpBack', { time: label });
    this.jumpEl.classList.toggle('is-forward', dir > 0);
    this.jumpEl.classList.toggle('is-back', dir < 0);
    this.jumpText.textContent = label;
    if (changedSide || !this.jumpEl.firstChild) this.jumpEl.replaceChildren(jumpChevrons(dir), this.jumpText);
    this.jumpEl.hidden = false;

    if (wasHidden || changedSide) {
      this.jumpAnim?.cancel();
      this.jumpAnim = null;
      if (!isNone()) {
        const frames = isFull()
          ? [{ opacity: 0, transform: `translate3d(${dir > 0 ? -12 : 12}px, 0, 0)` }, { opacity: 1, transform: 'none' }]
          : [{ opacity: 0 }, { opacity: 1 }];
        this.jumpAnim = this.jumpEl.animate(frames, { duration: JUMP_IN_MS, easing: CURVE });
      }
    }

    this.jumpHoldTimer = setTimeout(() => this.fadeJump(), JUMP_HOLD_MS);
    clearTimeout(this.jumpChainTimer);
    this.jumpChainTimer = setTimeout(() => { this.jumpChainTimer = null; this.jumpDir = 0; this.jumpTotal = 0; }, JUMP_CHAIN_MS);
  }

  fadeJump() {
    this.jumpHoldTimer = null;
    this.letSceneGo();
    this.jumpAnim?.cancel();
    this.jumpAnim = null;
    if (isNone()) {
      this.jumpEl.hidden = true;
      return;
    }
    this.jumpAnim = this.jumpEl.animate([{ opacity: 1 }, { opacity: 0 }], { duration: JUMP_OUT_MS, easing: CURVE, fill: 'forwards' });
    this.jumpHideTimer = setTimeout(() => {
      this.jumpHideTimer = null;
      this.jumpAnim?.cancel();
      this.jumpAnim = null;
      this.jumpEl.hidden = true;
    }, JUMP_OUT_MS);
  }

  second() {
    if (this.channel) {
      if (!this.channel.fails && !this.recorded) {
        this.watchedS += 1;
        if (this.watchedS >= LIVE_WATCH_S) {
          this.recorded = true;
          store.watchChannel(this.channel.id);
          forgetMine(store.profileId);
        }
      }
      return;
    }
    if (this.paused || this.view.loading) {
      this.paintEnds({ force: true });
      return;
    }
    this.card?.tick();
    if (this.paused || !this.total) return;
    this.goTo(this.at + 1);
    if (this.rest) this.rest -= 1;
    const part = !this.rest && !this.gone && this.parts.toSkip(this.at);
    if (part) this.skip(part);
    this.paintOffer({ byItself: true });
  }

  remainingSeconds() {
    if (!this.total || !this.hasRealDuration) return 0;
    const end = Math.min(this.total, this.over ?? this.total);
    if (end <= this.at) return 0;
    let skip = 0;
    let cursor = this.at;
    for (const part of this.parts?.list ?? []) {
      if (!this.parts.byItself(part) || this.parts.wanted.has(part)) continue;
      const s = Math.max(cursor, part.start);
      const e = Math.min(end, part.end);
      if (e > s) {
        skip += e - s;
        cursor = e;
      }
    }
    return Math.max(0, end - this.at - skip);
  }

  paintEnds({ force = false } = {}) {
    if (!this.endsEl) return;
    const now = Date.now();
    if (!force && this.endsCheckedAt && now - this.endsCheckedAt < 1000) return;
    this.endsCheckedAt = now;
    const opening = this.el?.classList.contains('is-opening') || Boolean(this.loadingScreen);
    const left = !opening && this.hasRealDuration ? this.remainingSeconds() : 0;
    const text = left >= ENDS_MIN_S ? tr('player.endsAt', { time: clock24(now + left * 1000) }) : '';
    if (text !== this.endsText) {
      this.endsText = text;
      this.endsEl.textContent = text;
      this.endsEl.hidden = !text;
      if (this.topRightEl && this.isReal) this.topRightEl.hidden = !text;
    }
  }

  paint() {
    this.toggle.replaceChildren(icon(this.paused ? 'play' : 'pause'));
    this.toggle.setAttribute('aria-label', tr(this.paused ? 'player.play' : 'player.pause'));
    if (!this.total) return;
    const at = this.dragAt ?? this.at;
    this.left.textContent = clock(at, this.total);
    // A length nobody told us is not made up on the screen.
    const full = this.hasRealDuration || this.expectedDuration ? clock(this.total, this.total) : '';
    if (this.rightText !== full) {
      this.rightText = full;
      this.right.textContent = full;
    }
    for (const { start, end, fill } of this.pieces) fill.style.transform = `scaleX(${Math.max(0, Math.min(1, (at - start) / (end - start)))})`;
    this.knob.style.transform = `translateX(${(at / this.total) * 100}%)`;
    if (this.dragAt === null) this.range.value = at;
  }

  // Parts ------------------------------------------------------------------------

  // Goes over a part by itself, and says so.
  skip(part) {
    this.goTo(part.end);
    this.justSkipped = part;
    clearTimeout(this.telling);
    this.telling = setTimeout(() => { this.justSkipped = null; this.paintOffer(); }, SAY_LONG_MS);
  }

  // It goes back to where the part starts, and stays there.
  watchPart(part) {
    this.justSkipped = null;
    this.parts.wanted.add(part);
    this.goTo(part.start);
    this.paintOffer();
  }

  // Above the time line: a button to skip this part, or what was just skipped. byItself: nobody pressed anything.
  paintOffer({ byItself = false } = {}) {
    if (!this.total) return;
    const part = this.parts.toOffer(this.at);
    const [kind, about] = this.justSkipped ? ['skipped', this.justSkipped] : part ? ['skip', part] : [null, null];
    if (about === (this.offered?.about ?? null) && kind === (this.offered?.kind ?? null)) return; // nothing new
    const was = this.offered;
    this.offered = kind && { kind, about };
    const isPhone = this.view.app.view === 'phone';
    if (!kind) {
      this.offer.replaceChildren();
      if (isPhone) this.offer.hidden = true;
      if (was && this.focus === OFFER) this.toLine();
      this.scheduleQuiet();
      return;
    }
    if (isPhone) this.offer.hidden = false;
    else this.wakeControls({ hold: true });
    const props = { tabindex: this.view.hasKeyboard ? null : '-1' };
    if (kind === 'skipped') this.offer.replaceChildren(el('span', {}, tr(`skipped.${about.kind}`)), button(tr('skipped.watch'), null, { ...props, onclick: (event) => { event.stopPropagation(); this.watchPart(about); } }));
    else this.offer.replaceChildren(button(tr(`skip.${about.kind}`), 'following', { ...props, onclick: (event) => { event.stopPropagation(); this.goTo(about.end); this.paintOffer(); } }));
    // The first time, OK is all it takes. Whoever went to this part by hand does not lose the time line.
    const canTake = this.view.app.view === 'tv' && !this.panel && !this.card && this.focus === LINE;
    if (kind === 'skip' && canTake && !this.parts.wanted.has(about) && (byItself || !this.el.isConnected)) this.toOffer();
    else if (this.focus === OFFER) this.toOffer();
  }

  // Audio and subtitles ----------------------------------------------------------

  // The file with the words on the screen, or null.
  get words() {
    if (!this.title || (!this.video && !this.session)) return null;
    const language = wordsNow(this.route, this.video, this.session);
    if (!language) return null;
    const first = subtitlesNow(this.route, this.video, language, this.session);
    if (!first) return null;
    if (!this.subTempSkipped?.has(first.id)) return first;
    const all = subtitlesIn(this.route, this.video, language, this.session);
    return all.find((f) => !store.refused.has(f.id) && !store.broken.has(f.id) && !this.subTempSkipped.has(f.id)) ?? first;
  }

  // Asked for and not here yet.
  get isFetchingWords() { return Boolean(this.isReal && this.vttTrackId && !this.vttCues && this.vttTrackId === this.words?.id); }

  cancelSubtitleFetch() {
    clearTimeout(this.subRetryTimer);
    this.subRetryTimer = null;
    this.subAbort?.abort();
    this.subAbort = null;
  }

  renderExternalCue() {
    if (!this.isReal) return;
    const current = this.words;
    if (!current || current.origin === 'embedded') return;
    // No words on screen until the new picture moves.
    if (!this.moving || !this.vttCues) {
      this.caption.textContent = '';
      this.caption.hidden = true;
      return;
    }
    const text = cueAt(this.vttCues, this.at);
    this.caption.textContent = text;
    this.caption.hidden = !text;
    this.caption.className = `player-words is-${store.me.options.subtitleSize}`;
    this.caption.setAttribute('lang', current.language);
  }

  async applySubtitle({ attempt = 0 } = {}) {
    if (!this.isReal) { this.paintWords(); return; }
    const current = this.words;
    this.caption.className = `player-words is-${store.me.options.subtitleSize}`;
    if (!current) {
      this.vttSeq += 1;
      this.cancelSubtitleFetch();
      this.vttCues = null;
      this.vttTrackId = null;
      this.bridge?.setSubtitleTrack(null);
      this.caption.textContent = '';
      this.caption.hidden = true;
      this.panel?.draw();
      return;
    }
    this.caption.setAttribute('lang', current.language);
    if (current.origin === 'embedded') {
      this.vttSeq += 1;
      this.cancelSubtitleFetch();
      this.vttCues = null;
      this.vttTrackId = null;
      this.bridge?.setSubtitleTrack(current.playerId ?? current.index);
      this.panel?.draw();
      return;
    }
    // External subtitle: turn off embedded subtitle on player, fetch WebVTT via Couch with Bearer token.
    this.bridge?.setSubtitleTrack(null);
    if (attempt === 0 && this.vttTrackId === current.id) { // shown already, or on its way
      this.renderExternalCue();
      this.panel?.draw();
      return;
    }
    // Never two subtitle requests at a time — abort any earlier request before starting a new one.
    this.cancelSubtitleFetch();
    const seq = ++this.vttSeq;
    this.vttCues = null;
    this.vttTrackId = current.id;
    this.caption.textContent = '';
    this.caption.hidden = true;
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    this.subAbort = controller;
    this.panel?.draw();
    const ahead = attempt === 0 && this.wordsAhead?.id === current.id ? this.wordsAhead : null;
    if (ahead) this.wordsAhead = null;
    const res = await (ahead ? ahead.answer : source.subtitle(current.url, { signal: controller?.signal }));
    if (this.subAbort === controller) this.subAbort = null;
    if (this.gone || seq !== this.vttSeq || res.aborted) return;

    if (res.status === 404 && await this.askAnew()) {
      if (this.gone || seq !== this.vttSeq) return;
      this.vttTrackId = null;
      this.applySubtitle();
      return;
    }

    // 429, 503, or no connection is NOT wrong: wait Retry-After (at most 10 s), ask once more, then take next (never mark broken).
    if (res.temporary) {
      if (attempt === 0) {
        const waitS = Math.min(SUB_RETRY_MAX_S, Math.max(1, res.retryAfter ?? 2));
        this.subRetryTimer = setTimeout(() => {
          this.subRetryTimer = null;
          if (!this.gone && seq === this.vttSeq) this.applySubtitle({ attempt: 1 });
        }, waitS * 1000);
        return;
      }
      this.subTempSkipped.add(current.id);
      this.vttTrackId = null;
      const next = this.words;
      if (next && next.id !== current.id) {
        this.applySubtitle({ attempt: 0 });
      } else {
        this.panel?.draw();
      }
      return;
    }

    const parsed = res.ok ? parseVtt(res.text) : null;
    if (!res.ok || parsed === null) {
      // 422 (or unreadable file) is wrong -> silently take the next one!
      // 404: the play these words belong to is gone (the service began anew twice), which says nothing about the words.
      if (res.status === 404) this.subTempSkipped.add(current.id);
      else store.broken.add(current.id);
      this.vttTrackId = null;
      const next = this.words;
      if (next && next.id !== current.id) {
        this.applySubtitle({ attempt: 0 });
      } else {
        this.panel?.draw();
      }
      return;
    }
    this.vttCues = parsed;
    if (res.isInTime) confirmTiming(this.session, current.id);
    this.renderExternalCue();
    this.panel?.draw();
  }

  paintWords() {
    if (this.isReal) { this.applySubtitle(); return; }
    const { words } = this;
    this.caption.textContent = words ? (source.demo?.cues?.[words.language] ?? '') : '';
    this.caption.hidden = !words;
    this.caption.className = `player-words is-${store.me.options.subtitleSize}`;
    if (words) this.caption.setAttribute('lang', words.language);
    this.panel?.draw();
  }

  saveTitleChoice() {
    if (!this.isReal || !store.profileId || keep.isOffline()) return;
    const pick = store.me.options.picks[this.route.id] ?? {};
    const payload = {};
    if (pick.audio) payload.audio = pick.audio;
    if (pick.subtitles === OFF) payload.subtitlesOn = false;
    else if (pick.subtitles) { payload.subtitlesOn = true; payload.subtitle = pick.subtitles; }
    source.saveChoice(store.profileId, this.route.id, payload);
  }

  // What they choose here counts for the whole show. Their own list stays as it is. What they would get anyway is no choice:
  // who reads English because there is no Dutch, reads Dutch again as soon as an episode has it.
  useLanguage(code) {
    this.subTempSkipped?.clear();
    const isUsual = Boolean(code) && store.me.options.subtitlesOn && code === readable(this.route, this.video, this.session);
    this.view.app.keepOption('picks', withPick(this.route, { subtitles: isUsual ? null : code ?? OFF }));
    this.saveTitleChoice();
    this.paintWords();
  }

  useAudio(code) {
    this.choseAudio = true;
    this.view.app.keepOption('picks', withPick(this.route, { audio: code }));
    this.saveTitleChoice();
    if (this.isReal && this.session) {
      const track = audioTrackFor(this.session, code);
      if (track) this.bridge?.setAudioTrack(track.playerId ?? track.index);
    }
    this.panel?.draw();
  }

  // refuse: what they were reading was not right. Going back to one makes it good again.
  useSubtitles(file, refuse) {
    this.subTempSkipped?.delete(file.id);
    if (refuse && this.words) store.refused.add(this.words.id); else store.refused.delete(file.id);
    keepSubtitles(this.route, file);
    this.paintWords();
  }

  resize(size) {
    this.view.app.keepOption('subtitleSize', size);
    if (this.isReal && store.profileId && !keep.isOffline()) {
      source.saveSettings(store.profileId, store.me.options, store.me.profile.face);
    }
    this.caption.className = `player-words is-${store.me.options.subtitleSize}`;
    if (!this.isReal) this.paintWords();
    else this.panel?.draw();
  }

  // On and off with one key.
  subtitles() {
    if (!this.title) return;
    const { words } = this;
    const code = words ? null : this.read ?? readable(this.route, this.video, this.session);
    this.read = words?.language;
    if (!words && !code) { this.say(tr('words.none')); return; }
    this.useLanguage(code);
    this.say(tr(code ? 'player.wordsOn' : 'player.wordsOff'));
  }

  // Quality ----------------------------------------------------------------------

  // Updates the status line and redraws the open menu.
  tell(news, ms) {
    this.say(news ?? '', ms);
    this.panel?.draw();
  }

  // Goes on playing what there is until the other file is ready, and then changes at the same second.
  // refuse: what is playing now was not right.
  useVideo(file, refuse) {
    if (!file || !this.video) return;
    if (store.broken.has(file.id)) {
      this.failedQuality = file.quality;
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      return;
    }
    if (this.isReal) { this.useVideoReal(file, refuse); return; }
    clearTimeout(this.switching);
    this.coming = null;
    this.failedQuality = null;
    if (file.id === this.video.id) { this.tell(null); return; }
    this.coming = file;
    this.tell(tr('quality.switching'));
    this.switching = setTimeout(() => this.arrive(file, refuse), file.instant ? SWITCH_MS : Math.max(SWITCH_MS, this.view.app.finder.ms()));
  }

  // Prepare next version (/next), warm on menu open, and seamless swap --------

  cancelPrepare() {
    clearTimeout(this.prepareTimer);
    clearTimeout(this.prepareRetryTimer);
    this.prepareTimer = null;
    this.prepareRetryTimer = null;
    this.prepareSeq += 1;
  }

  schedulePrepare({ delay = PREPARE_DELAY_MS, isRetry = false } = {}) {
    if (!this.isReal || this.isKept || this.gone || !source.can('next')) return;
    clearTimeout(this.prepareTimer);
    clearTimeout(this.prepareRetryTimer);
    this.prepareTimer = null;
    this.prepareRetryTimer = null;
    const timer = setTimeout(() => {
      if (isRetry) this.prepareRetryTimer = null;
      else this.prepareTimer = null;
      this.prepareNext({ isRetry });
    }, delay);
    if (isRetry) this.prepareRetryTimer = timer;
    else this.prepareTimer = timer;
  }

  async prepareNext({ isRetry = false } = {}) {
    if (!this.isReal || this.isKept || this.gone || !source.can('next') || !this.playId || !this.session || !this.video) return;
    if (this.isSwapping || this.fetching || this.searching || this.checkingShort) return;
    const target = nextVideo(this.route, this.video, this.session);
    if (!target || !isReady(target)) return;
    if (this.prepared.has(target.id)) {
      if (this.panel) this.warmPrepared();
      return;
    }
    const seq = ++this.prepareSeq;
    const forVideoId = this.video.id;
    let res;
    try {
      res = await this.aboutPlay((play) => source.playNext(store.profileId, play, { file: target.id }));
    } catch {
      res = { ok: false };
    }
    if (this.gone || seq !== this.prepareSeq) return;
    if (res.ok && res.status === 'ready' && res.data?.chosen && safePlayUrl(res.data.stream)) {
      if (!res.data.playId || res.data.playId === this.playId) {
        this.prepared.set(res.data.chosen, res.data);
        if (this.video?.id === forVideoId && this.panel && !this.isSwapping) {
          this.warmPrepared();
        }
      }
      return;
    }
    if ((res.ok && res.status === 'none') || res.unsupported) return;
    if (!isRetry && !this.gone && !this.isSwapping && this.video?.id === forVideoId) {
      this.schedulePrepare({ delay: PREPARE_RETRY_MS, isRetry: true });
    }
  }

  warmPrepared() {
    if (!this.canSwap || this.isKept || this.gone || !this.session || !this.video || this.isSwapping) return;
    const target = nextVideo(this.route, this.video, this.session);
    if (!target) return;
    const ready = this.prepared.get(target.id);
    if (!ready || !safePlayUrl(ready.stream)) return;
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    if (warmInPlayer(this.bridge, {
      url: ready.stream,
      startTime: this.at,
      bytes: ready.chosenBytes || undefined,
      seconds: this.hasRealDuration ? this.total : (this.expectedDuration || undefined),
    })) {
      this.warmedUrl = ready.stream;
      this.fetchWordsAhead(ready, target);
    }
  }

  // The words another version starts with are fetched while the film that is on goes on: nobody misses a line.
  fetchWordsAhead(data, file) {
    if (!this.session || this.subAbort) return; // never two at a time
    const session = { ...this.session, groups: [] };
    updatePlaySession(session, data);
    const language = wordsNow(this.route, file, session);
    const first = language ? subtitlesNow(this.route, file, language, session) : null;
    if (!first?.url || first.origin === 'embedded' || this.wordsAhead?.id === first.id) return;
    this.wordsAhead = { id: first.id, answer: source.subtitle(first.url) };
  }

  scheduleWarmRelease() {
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    if (!this.warmedUrl || this.isSwapping || !this.canSwap) return;
    this.warmTimer = setTimeout(() => {
      this.warmTimer = null;
      if (this.gone || this.panel || this.isSwapping) return;
      this.releaseWarm();
    }, WARM_RELEASE_MS);
  }

  releaseWarm() {
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    if (!this.warmedUrl) return;
    this.warmedUrl = null;
    if (this.canSwap) warmInPlayer(this.bridge, null);
  }

  cancelPendingSwap() {
    this.swapSeq += 1;
    this.swapPending = null;
    this.activePlayerSwap = null;
    this.swapTried.clear();
    this.coming = null;
  }

  beginPlayerSwap(job) {
    this.activePlayerSwap = job;
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    this.warmedUrl = null;
    if (this.view.hasKeyboard) {
      this.bridge.setVolume?.(store.player.volume);
      this.bridge.setMuted?.(store.player.muted);
    }
    swapInPlayer(this.bridge, {
      url: job.resData.stream,
      startTime: Math.max(0, this.at || 0),
      bytes: job.resData.chosenBytes || undefined,
      seconds: this.hasRealDuration ? this.total : (this.expectedDuration || undefined),
      autoplay: !this.paused,
      ...this.cardWords(),
    });
    this.fetchWordsAhead(job.resData, job.file);
  }

  onBridgeSwapped(payload = {}) {
    if (this.gone) return;
    const job = this.activePlayerSwap;
    this.activePlayerSwap = null;
    if (!job || !this.session || !job.resData) return;
    const isLatest = job.seq === this.swapSeq;
    if (isLatest) this.swapPending = null;

    if (job.refuse) {
      for (const id of job.rejected) store.refused.add(id);
    } else if (!job.isAuto && job.file?.id) {
      store.refused.delete(job.file.id);
    }
    updatePlaySession(this.session, job.resData);
    this.video = sessionFileById(this.session, job.resData.chosen) ?? job.file;
    if (!job.isAuto && this.video) {
      keepVideo(this.route, this.video);
      store.quality = this.video.quality;
    }
    if (Number.isFinite(payload.currentTime)) this.at = payload.currentTime;
    this.tracksSeen = null;
    this.isFileOpen = true;
    this.checkingShort = false;
    this.shortRejected = false;
    this.leaving = null;
    this.knocksSince = null;
    this.finishStall();
    if (this.errorOverlay) this.closeError();
    this.el.classList.remove('is-opening');
    setVideoBackdrop(true);
    this.justSwappedPaused = Boolean(this.paused);
    this.moving = true;
    this.hasMoved = true;
    if (this.video) this.shown.add(this.video.id);
    this.firstPictureSent = true;
    this.streamOpenAt = job.startedAt;
    diary.play({ play: this.playId, event: 'first_picture', ms: Date.now() - job.startedAt, file: this.video?.id ?? null });
    this.rebuildParts(this.total);

    this.cancelSubtitleFetch();
    this.subTempSkipped.clear();
    this.vttCues = null;
    this.vttTrackId = null;
    this.caption.textContent = '';
    this.caption.hidden = true;
    this.applySubtitle();

    if (isLatest || !this.swapPending) {
      this.coming = null;
      this.failedQuality = null;
      this.swapTried.clear();
      this.tell(null);
      this.schedulePrepare();
    } else {
      this.panel?.draw();
    }
    this.paint();
    this.paintEnds({ force: true });
    this.paintOffer();
  }

  async onBridgeSwapFailed(payload = {}) {
    if (this.gone) return;
    const job = this.activePlayerSwap;
    this.activePlayerSwap = null;
    if (!job) return;
    const isLatest = job.seq === this.swapSeq;
    if (isLatest) this.swapPending = null;
    const code = payload?.code || 'SWAP_FAILED';
    diary.play({ play: this.playId, event: 'file_failed', ms: Date.now() - job.startedAt, code, file: job.file?.id ?? null });
    if (job.file?.id) {
      store.broken.add(job.file.id);
      this.prepared.delete(job.file.id);
    }
    if (!isLatest) return;

    if (job.isAuto) {
      if (job.oldResumed && this.stallAt === null) {
        if (this.playId && this.video?.id && store.profileId) {
          this.aboutPlay((play) => source.playChoose(store.profileId, play, this.video.id)).catch(() => {});
        }
        this.schedulePrepare();
        return;
      }
      await this.continueAutoSwapFailure(job);
      return;
    }

    this.coming = null;
    this.swapTried.clear();
    this.failedQuality = job.file?.quality ?? null;
    this.tell(tr('quality.failed'), SAY_LONG_MS);
    if (this.playId && this.video?.id && store.profileId) {
      this.aboutPlay((play) => source.playChoose(store.profileId, play, this.video.id)).catch(() => {});
    }
    if (this.stallAt !== null && !this.paused) this.watchStall();
    this.schedulePrepare();
  }

  async continueAutoSwapFailure(job) {
    const { once, wasOn, failedId } = job;
    if (this.autoRetries < AUTO_RETRIES_MAX && this.playId && job.file?.id) {
      this.autoRetries += 1;
      const leaving = {};
      this.leaving = leaving;
      const res = await this.aboutPlay((play) => source.playReject(store.profileId, play, job.file.id, { once: false }));
      if (this.gone || this.leaving !== leaving) return;
      this.leaving = null;
      if (res.ok && res.status === 'ready' && safePlayUrl(res.data.stream) && res.data.chosen && res.data.chosen !== job.file.id && res.data.chosen !== failedId && !store.broken.has(res.data.chosen)) {
        const nextFile = sessionFileById(this.session, res.data.chosen) ?? { id: res.data.chosen };
        this.beginPlayerSwap({
          seq: ++this.swapSeq,
          file: nextFile,
          refuse: false,
          once,
          wasOn,
          failedId,
          rejected: [],
          startedAt: Date.now(),
          resData: res.data,
          isAuto: true,
          oldResumed: false,
        });
        return;
      }
      if (res.away) { this.waitForLine(); return; }
      if (res.ok && res.status === 'fetching') {
        const same = wasOn && once ? await source.playChoose(store.profileId, this.playId, failedId) : null;
        if (this.gone) return;
        if (same?.ok && same.status === 'ready') this.openAgain();
        else this.enterFetching(store.profileId, res.playId ?? this.playId, res);
        return;
      }
    }
    this.showBrokenError({ once });
  }

  async useVideoSwap(file, refuse) {
    if (!this.playId || !this.session) return;
    const prevPending = this.swapPending || this.activePlayerSwap;
    const target = refuse && this.isSwapping
      ? nextVideo(this.route, this.video, this.session, this.swapTried)
      : file;
    if (!target) return;
    if (target.id === this.video.id) {
      if (this.swapPending && !this.activePlayerSwap) {
        this.swapSeq += 1;
        this.swapPending = null;
        this.coming = null;
        this.swapTried.clear();
        if (this.playId && this.video?.id && store.profileId) {
          this.aboutPlay((play) => source.playChoose(store.profileId, play, this.video.id)).catch(() => {});
        }
        this.tell(null);
      } else if (!this.activePlayerSwap) {
        this.tell(null);
      }
      return;
    }
    if (store.broken.has(target.id)) {
      this.failedQuality = target.quality;
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      return;
    }

    const rejectFileId = refuse && prevPending?.refuse && prevPending.file?.id
      ? prevPending.file.id
      : this.video.id;
    const rejected = refuse
      ? [...new Set([...(prevPending?.refuse ? prevPending.rejected : []), rejectFileId])]
      : [];
    const seq = ++this.swapSeq;
    const startedAt = Date.now();
    this.cancelPrepare();
    clearTimeout(this.warmTimer);
    this.warmTimer = null;
    this.swapTried.add(target.id);
    this.coming = target;
    this.failedQuality = null;
    const once = Boolean(refuse && (this.stallAt !== null || Date.now() - this.stoodAt < JUST_STILL_MS) && source.can('reject_once'));
    const wish = {
      seq,
      file: target,
      refuse: Boolean(refuse),
      once,
      rejected,
      startedAt,
      resData: null,
      isAuto: false,
    };
    this.swapPending = wish;
    this.tell(tr('quality.switching'));

    let res;
    if (refuse) {
      res = await this.aboutPlay((play) => source.playReject(store.profileId, play, rejectFileId, { once }));
      if (this.gone || seq !== this.swapSeq) return;
      const isThere = res.ok && res.status === 'ready';
      if (isThere ? res.data.chosen !== target.id && target.instant : res.ok && target.instant) {
        res = await source.playChoose(store.profileId, this.playId, target.id);
        if (this.gone || seq !== this.swapSeq) return;
      }
    } else {
      res = await this.aboutPlay((play) => source.playChoose(store.profileId, play, target.id));
      if (this.gone || seq !== this.swapSeq) return;
    }

    if (res.ok && res.status === 'fetching') {
      this.cancelPendingSwap();
      this.enterFetching(store.profileId, res.playId ?? this.playId, res);
      return;
    }
    if (!res.ok || res.status !== 'ready' || !safePlayUrl(res.data.stream)) {
      this.swapPending = null;
      this.coming = null;
      this.swapTried.clear();
      this.failedQuality = target.quality;
      store.broken.add(target.id);
      this.prepared.delete(target.id);
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      if (refuse && this.playId && this.video?.id && store.profileId) {
        this.aboutPlay((play) => source.playChoose(store.profileId, play, this.video.id)).catch(() => {});
      }
      return;
    }
    if (res.data.chosen === this.video?.id) {
      this.swapPending = null;
      this.coming = null;
      this.swapTried.clear();
      this.tell(null);
      return;
    }
    wish.file = sessionFileById(this.session, res.data.chosen) ?? target;
    wish.resData = res.data;
    this.beginPlayerSwap(wish);
  }

  async useVideoReal(file, refuse) {
    if (this.canSwap) {
      await this.useVideoSwap(file, refuse);
      return;
    }
    if (file.id === this.video.id) { this.tell(null); return; }
    if (!this.playId || !this.session) return;
    this.coming = file;
    this.failedQuality = null;
    this.tell(tr('quality.switching'));
    // Hide words and show the darkened title picture while switching to another file.
    this.moving = false;
    this.el.classList.add('is-opening');
    this.el.classList.remove('is-quiet');
    this.paintEnds({ force: true });
    clearTimeout(this.quietTimer);
    this.caption.textContent = '';
    this.caption.hidden = true;
    setVideoBackdrop(false);
    const prevFile = this.video;
    let res;
    if (refuse) {
      // Who presses this because the film stood still says nothing about the film.
      const once = (this.stallAt !== null || Date.now() - this.stoodAt < JUST_STILL_MS) && source.can('reject_once');
      res = await this.aboutPlay((play) => source.playReject(store.profileId, play, prevFile.id, { once }));
      if (this.gone) return;
      // The one from the menu goes before the pick of the service, unless that means waiting for nothing.
      const isThere = res.ok && res.status === 'ready';
      if (isThere ? res.data.chosen !== file.id && file.instant : res.ok && file.instant) {
        res = await source.playChoose(store.profileId, this.playId, file.id);
        if (this.gone) return;
      }
    } else {
      res = await this.aboutPlay((play) => source.playChoose(store.profileId, play, file.id));
    }
    if (this.gone) return;
    if (res.ok && res.status === 'fetching') {
      this.coming = null;
      this.enterFetching(store.profileId, res.playId ?? this.playId, res);
      return;
    }
    if (!res.ok || res.status !== 'ready' || !safePlayUrl(res.data.stream)) {
      this.coming = null;
      this.failedQuality = file.quality;
      this.moving = true;
      this.el.classList.remove('is-opening');
      this.paintEnds({ force: true });
      setVideoBackdrop(true);
      this.renderExternalCue();
      store.broken.add(file.id);
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      return;
    }
    if (refuse) store.refused.add(prevFile.id); else store.refused.delete(file.id);
    this.manualSwitch = { prevFile, before: fileOnNow(this.session), file };
    updatePlaySession(this.session, res.data);
    this.video = sessionFileById(this.session, res.data.chosen) ?? file;
    keepVideo(this.route, this.video);
    store.quality = this.video.quality;
    this.openStream(this.session.stream, this.at);
    this.panel?.draw();
  }

  arrive(file, refuse) {
    this.coming = null;
    if (file.fails) {
      this.failedQuality = file.quality;
      store.broken.add(file.id);
      this.tell(tr('quality.failed'), SAY_LONG_MS);
      return;
    }
    this.failedQuality = null;
    if (refuse) store.refused.add(this.video.id);
    store.refused.delete(file.id);
    this.video = file;
    keepVideo(this.route, file);
    store.quality = file.quality;
    this.tell(null);
    this.paintWords(); // another file may bring its own
  }

  // The menus --------------------------------------------------------------------

  placePanel(id) {
    if (!this.panel) return;
    this.el.classList.toggle('has-wide-panel', this.panel.el.classList.contains('is-wide'));
    if (this.view.app.view === 'phone') return;
    const btn = this.openers[id];
    const playerRect = this.el.getBoundingClientRect?.();
    const btnRect = btn?.getBoundingClientRect?.();
    if (!playerRect || !btnRect || playerRect.width <= 0 || btnRect.width <= 0) return;
    const scale = this.el.offsetWidth > 0 ? playerRect.width / this.el.offsetWidth : 1;
    const playerW = playerRect.width / scale;
    const isTv = this.view.app.view === 'tv';
    const edge = isTv ? 96 : 36;
    const panelW = this.panel.el.offsetWidth || (this.panel.el.classList.contains('is-wide') ? (isTv ? 1060 : 540) : (isTv ? 600 : 300));
    const rawRight = (playerRect.right - btnRect.right) / scale;
    const right = Math.max(edge, Math.min(rawRight, Math.max(edge, playerW - panelW - edge)));
    this.panel.el.style.right = `${Math.round(right)}px`;
  }

  openPanel(id) {
    if (this.isReal && !this.session) return;
    if (this.panel?.id === id) { this.closePanel(); return; }
    this.closePanel({ immediate: true });
    this.el.querySelectorAll('.panel.is-leaving').forEach((n) => n.remove());
    const make = () => (id === 'quality' ? qualityMenu(this) : languageMenu(this));
    this.panel = new Panel({ id, make, mark: (node) => this.view.mark(node), close: () => this.closePanel(), place: () => this.placePanel(id) });
    this.el.classList.add('has-panel');
    this.wakeControls({ hold: true });
    this.el.append(this.panel.el);
    this.panel.draw({ animate: true });
    if (id === 'quality' || id === 'languages') this.warmPrepared();
  }

  closePanel({ immediate = false } = {}) {
    if (!this.panel) return;
    const { id, el: node } = this.panel;
    if (immediate) node.remove(); else leave(node);
    this.panel = null;
    this.el.classList.remove('has-panel');
    this.enterBar(this.buttons.indexOf(this.openers[id]));
    this.scheduleQuiet();
    if (!immediate) this.scheduleWarmRelease();
  }

  // For the preview: a menu, or the page in it with all the languages, 'languages-more'.
  showMenu(name) {
    const [id, page] = name.split('-');
    if (!this.title || !['quality', 'languages'].includes(id)) return;
    this.openPanel(id);
    if (page === 'more') this.panel.el.querySelector('.choice-others')?.click();
  }

  // The next episode -----------------------------------------------------------

  // For the preview bar and the tests: straight to where the credits start, or to the start of another part.
  toEnding() { this.goTo(this.over); }
  toPart(kind) {
    const part = this.parts?.list.find((p) => p.kind === kind);
    if (!part) return;
    this.goTo(part.start);
    this.paintOffer({ byItself: true });
  }

  checkEnd({ ended = false } = {}) {
    if (!ended && (!this.total || this.at < this.over)) { this.closeCard(); return; }
    const next = this.nextTarget();
    if (this.card || this.stopped || !next || this.panel || this.gone) return;
    const askAfter = this.nextAskAfter ?? store.me.options.askAfter;
    const asks = askAfter > 0 && store.unattended >= askAfter;
    this.toLine();
    this.wakeControls({ hold: true });
    this.card = new NextCard(next.route, {
      asks,
      info: next.info,
      countdownSeconds: this.countdownSeconds,
      go: (pressed) => this.goOn(pressed),
      stop: () => this.view.app.back(),
    });
    this.el.classList.add('has-next');
    this.el.append(this.card.el);
    if (this.isReal && !asks) {
      clearInterval(this.nextTick);
      this.nextTick = setInterval(() => this.card?.tick(), 1000);
    }
    if (asks) {
      this.paused = true;
      if (this.isReal) this.bridge?.pause();
      this.paint();
    }
  }

  closeCard() {
    clearInterval(this.nextTick);
    this.nextTick = null;
    if (!this.card) return;
    leave(this.card.el);
    this.card = null;
    this.el.classList.remove('has-next');
    this.scheduleQuiet();
  }

  goOn(pressed) {
    this.closeCard();
    this.stopped = true; // when the next one cannot be found, this does not start again by itself
    this.paused = false;
    store.unattended = pressed ? 0 : store.unattended + 1;
    const next = this.nextTarget()?.route;
    if (next) playInstead(this.view, next);
  }

  // Keys -------------------------------------------------------------------------

  // Shell media remote keys (play, pause, playPause, stop, rewind, fastForward, previous, next, subtitles, channelUp, channelDown, channelList).
  mediaKey(action) {
    if (this.channel) {
      if (action === 'stop') {
        this.liveNumber?.cancel();
        this.closeLiveList();
        this.view.app.back();
      } else if (action === 'channelUp' || action === 'next') {
        this.closeLiveList();
        this.zap(1);
      } else if (action === 'channelDown' || action === 'previous') {
        this.closeLiveList();
        this.zap(-1);
      } else if (action === 'channelList') {
        if (this.view.app.view !== 'phone') {
          this.liveNumber?.cancel();
          this.toggleLiveList();
        }
      }
      return;
    }
    this.wakeControls();
    if (action === 'play' && this.paused) this.pause();
    else if (action === 'pause' && !this.paused) this.pause();
    else if (action === 'playPause') this.pause();
    else if (action === 'stop') this.view.app.back();
    else if (action === 'rewind') this.seek(-STEP);
    else if (action === 'fastForward') this.seek(STEP);
    else if (action === 'subtitles') this.subtitles();
    else if (action === 'next') {
      const next = this.nextTarget()?.route;
      if (next) playInstead(this.view, next);
    } else if (action === 'previous' && this.route.s) {
      const prev = this.prevTarget();
      if (prev) playInstead(this.view, prev);
    }
  }

  type(key) {
    if (!this.channel || this.view.app.view === 'phone') return false;
    const used = this.liveNumber?.type(key) ?? false;
    if (used) this.liveListPanel?.resetIdle();
    return used;
  }

  // Back closes the menu first, one page at a time, or says no to the next episode. With nothing left to watch it leaves as well.
  peel() {
    if (this.channel) {
      if (this.liveNumber?.cancel()) return true;
      if (this.liveListPanel?.isOpen) { this.closeLiveList(); return true; }
      return false;
    }
    if (this.errorOverlay) return false;
    if (this.card) {
      const more = !this.card.asks && this.at < this.total;
      this.closeCard();
      this.stopped = true;
      return more;
    }
    if (!this.panel) return false;
    this.panel.back();
    return true;
  }

  key(name) {
    if (this.channel) {
      if (name === 'back') this.view.app.back();
      else if (name === 'mute' || name === 'full') this[name]();
      else if (name === 'enter' || name === 'space') {
        if (name === 'enter' && this.liveNumber?.isTyping) this.liveNumber.enter();
        else if (this.liveListPanel?.isOpen) this.liveListPanel.choose();
        else if ((this.isRealLive ? this.liveFailed : this.channel.fails) && this.liveTroubleBtn) this.liveTroubleBtn.click();
        else if (!this.livePlayBtn.hidden) this.livePlayBtn.click();
        else if (this.view.app.view === 'tv' && !(this.isRealLive ? this.liveFailed : this.channel.fails)) this.openLiveList();
        else this.showLiveBar();
      } else if (this.liveListPanel?.isOpen) {
        if (name === 'up') { this.liveNumber?.cancel(); this.liveListPanel.step(-1); }
        else if (name === 'down') { this.liveNumber?.cancel(); this.liveListPanel.step(1); }
        else if (name === 'right') this.closeLiveList();
      } else if (name === 'up') this.zap(1);
      else if (name === 'down') this.zap(-1);
      else if (name === 'left' || name === 'right') this.showLiveBar(); // what is this, and until when
      return;
    }
    if (this.errorOverlay) {
      if (name === 'back') this.view.app.back();
      else if (name === 'left') this.focusError(this.errorAt - 1);
      else if (name === 'right') this.focusError(this.errorAt + 1);
      else if (name === 'enter' || name === 'space') this.errorButtons[this.errorAt]?.click();
      return;
    }
    this.wakeControls();
    const { hasKeyboard } = this.view;
    const upDown = name === 'up' || name === 'down';
    if (name === 'back') this.view.app.back();
    else if (['mute', 'subtitles', 'full'].includes(name)) this[name]();
    else if (this.card && !(hasKeyboard && upDown)) this.card.key(name);
    else if (this.panel) this.panel.key(name);
    // With a keyboard up and down are for the sound, and Tab reaches the buttons.
    else if (hasKeyboard && upDown) this.volume(name === 'up' ? LOUDER : -LOUDER);
    else if (this.focus >= 0 && !hasKeyboard) this.barKey(name);
    else if (name === 'enter' && this.focus === OFFER) this.offer.querySelector('button')?.click();
    else if (name === 'enter' || name === 'space') this.pause();
    else if (name === 'left') this.seek(-STEP);
    else if (name === 'right') this.seek(STEP);
    else if (name === 'up') { if (this.offered) this.toOffer(); }
    else if (name === 'down') { if (this.focus === OFFER) this.toLine(); else this.enterBar(this.buttons.indexOf(this.toggle)); }
  }

  barKey(name) {
    if (name === 'enter') this.buttons[this.focus]?.click();
    else if (name === 'left') this.enterBar(Math.max(0, this.focus - 1));
    else if (name === 'right') this.enterBar(Math.min(this.buttons.length - 1, this.focus + 1));
    else if (name === 'up') this.toLine();
  }

  // The buttons under the time line, the time line itself, and what is offered above it.
  enterBar(at) { this.stand(at, this.buttons[at]); }
  toLine() { this.stand(LINE, null); }
  toOffer() { this.stand(OFFER, this.offer.querySelector('button')); }

  stand(at, node) {
    this.focus = at;
    this.el.classList.toggle('is-on-line', at === LINE);
    this.view.mark(node);
  }

  snapshot() {
    if (this.channel) {
      return {
        channel: this.channel.id,
        ...(this.liveLine ? { line: { list: this.liveLine.list, kind: this.liveLine.kind } } : {}),
      };
    }
    // A film that still stands where it was left keeps the time of that place, or an old place would look like a new one.
    const stands = this.waitingToPlay && !this.isPlaceChosen;
    return {
      at: this.pendingAt > 0 || this.asksPlace ? null : this.at, t: stands ? this.placeSince : Date.now(),
      paused: this.paused, stopped: this.stopped, ...(this.waitingToPlay ? { startPaused: true } : {}),
    };
  }

  destroy() {
    this.gone = true;
    clearInterval(this.tick);
    clearInterval(this.nextTick);
    clearInterval(this.liveClockTimer);
    clearInterval(this.endsTimer);
    this.stopReporting();
    this.finishStall();
    this.cancelSubtitleFetch();
    this.jumpAnim?.cancel();
    for (const timer of [
      this.quiet, this.naming, this.telling, this.switching, this.barTimer, this.pollTimer,
      this.startTimer, this.quietTimer, this.liveStartTimer, this.zapTimer, this.liveWatchTimer,
      this.liveEndTimer, this.liveAfterOpenTimer, this.demoMoveTimer,
      this.jumpHoldTimer, this.jumpHideTimer, this.jumpChainTimer, this.sceneTimer, this.tapPendingTimer, this.tapSkipTimer,
      this.stallTimer, this.againTimer, this.prepareTimer, this.prepareRetryTimer, this.warmTimer,
      this.keptPlaceTimer, this.heldTimer,
    ]) clearTimeout(timer);
    this.liveLineSeq += 1;
    this.liveLineUnsub?.();
    this.liveLineUnsub = null;
    this.liveNumber?.cancel();
    this.liveCover?.destroy();
    this.liveListPanel?.destroy();
    this.liveListPanel = null;
    this.prepareSeq += 1;
    this.swapSeq += 1;
    this.swapPending = null;
    this.activePlayerSwap = null;
    this.warmedUrl = null;
    this.unbindUnload();
    this.unbindReturn();
    if (this.loadingScreen) {
      this.loadingScreen.close();
      if (this.view.loading === this.loadingScreen) this.view.loading = null;
      this.loadingScreen = null;
    }
    if ((this.isReal || this.isRealLive) && !this.endedSent) {
      this.endedSent = true;
      const code = this.errorOverlay || this.liveFailed ? 'error' : this.fetching ? 'fetching_back' : 'back';
      diary.play({
        play: this.isRealLive ? this.channel?.id ?? null : this.playId,
        event: 'ended',
        ms: Math.round((this.at || 0) * 1000),
        code,
        file: this.video?.id ?? null,
      });
    }
    diary.step('stop', this.channel ? 'live-play' : 'play', this.channel ? this.channel.id : this.route.id);
    if (this.isReal) {
      if (this.searching && !this.fetching && this.playId && store.profileId) {
        this.searching = false;
        source.playCancel(store.profileId, this.playId);
      }
      this.fetching = false;
      this.rememberPlace();
      if (!this.isKept || !keep.isOffline()) this.reportStop({ keepalive: true }); // a streamed one is sent later by itself
      this.unbindBridge();
      this.bridge?.stop();
      setVideoBackdrop(false);
    } else if (this.isRealLive) {
      this.liveSeq += 1;
      this.liveActiveSeq = null;
      this.livePlaying = false;
      this.unbindBridge();
      this.bridge?.stop();
      setVideoBackdrop(false);
    }
    setTimeout(() => fresh.onPlayerClose(), 0);
    // Opening the player for a few seconds (or a rejected short placeholder) does not count as watching.
    if (this.shortRejected || !this.title || !this.total || Math.abs(this.at - this.begin) < 30) return;
    const { s, e } = this.route;
    // Someone who saw all of it goes on with the next episode, or is done with the title.
    if (this.at >= this.over || (this.isKept && this.at / this.total >= 0.9)) {
      if (s) store.addWatched({ id: this.title.id, s, e });
      else if (this.isKept) store.setTitleWatched(this.title.id, true);
      const next = this.nextTarget()?.route;
      if (next && !(this.isKept && store.isEpisodeWatched(this.title.id, next.s, next.e))) {
        store.setProgress(this.title.id, { s: next.s, e: next.e, at: 0 });
      } else {
        store.removeProgress(this.title.id);
      }
      return;
    }
    const at = this.at / this.total;
    store.setProgress(this.title.id, s ? { s, e, at } : { at });
  }
}
