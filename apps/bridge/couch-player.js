/* Shared Couch playback & shell interface (ES5 / Chromium 56 compatible).
 *
 * Works identically across:
 *   1. Android WebView + Media3 ExoPlayer (window.CouchAndroid)
 *   2. Samsung Tizen TV packaged app + AVPlay (window.CouchTizenHost, same window)
 *   3. Standard browser via an HTML5 <video> element
 *
 * Usage in the Couch web app:
 *   var player = window.CouchBridge.connect({ video: myVideoEl });
 */
(function (root) {
  'use strict';

  function createEmitter() {
    var listeners = {};
    return {
      on: function (event, fn) {
        if (typeof fn !== 'function') return function () {};
        if (!listeners[event]) listeners[event] = [];
        listeners[event].push(fn);
        return function () {
          var list = listeners[event];
          if (!list) return;
          var idx = list.indexOf(fn);
          if (idx >= 0) list.splice(idx, 1);
        };
      },
      off: function (event, fn) {
        var list = listeners[event];
        if (!list) return;
        var idx = list.indexOf(fn);
        if (idx >= 0) list.splice(idx, 1);
      },
      emit: function (event, payload) {
        var list = listeners[event];
        if (!list) return;
        var copy = list.slice();
        for (var i = 0; i < copy.length; i++) {
          try { copy[i](payload); } catch (e) { /* isolate listener errors */ }
        }
      },
    };
  }

  function initialState() {
    return {
      state: 'idle',
      currentTime: 0,
      duration: 0,
      paused: true,
      audioTracks: [],
      subtitleTracks: [],
    };
  }

  function applyStateEvent(store, event, payload) {
    if (!payload) return;
    if (event === 'state' && payload.state) {
      store.state = payload.state;
      store.paused = payload.state !== 'playing' && payload.state !== 'buffering';
    } else if (event === 'time') {
      if (typeof payload.currentTime === 'number') store.currentTime = payload.currentTime;
      if (typeof payload.duration === 'number') store.duration = payload.duration;
      if (typeof payload.filled === 'number') store.filled = payload.filled;
    } else if (event === 'tracks') {
      if (Array.isArray(payload.audio)) store.audioTracks = payload.audio;
      if (Array.isArray(payload.subtitles)) store.subtitleTracks = payload.subtitles;
    } else if (event === 'ended') {
      store.state = 'ended';
      store.paused = true;
    } else if (event === 'error') {
      store.state = 'error';
      store.paused = true;
    } else if (event === 'swapped') {
      if (typeof payload.currentTime === 'number') store.currentTime = payload.currentTime;
    }
  }

  function cloneState(store) {
    return {
      state: store.state,
      currentTime: store.currentTime,
      duration: store.duration,
      paused: store.paused,
      filled: store.filled,
      audioTracks: store.audioTracks.slice(),
      subtitleTracks: store.subtitleTracks.slice(),
    };
  }

  function emptyAbilities() {
    return {
      containers: [],
      video: [],
      audio: [],
      inside_subtitles: [],
      hdr: false,
      height: 1080,
    };
  }

  // -------------------------------------------------------------------------
  // 1. Android WebView + Media3 ExoPlayer adapter
  // -------------------------------------------------------------------------
  var shared = createEmitter();
  var activeAndroidDispatch = null;

  function installDispatch() {
    root.__couchPlayerDispatch = function (event, payload) {
      var data = payload || {};
      if (activeAndroidDispatch) activeAndroidDispatch(event, data);
      shared.emit(event, data);
    };
  }
  installDispatch();

  function createAndroidPlayer(nativeBridge) {
    var emitter = createEmitter();
    var state = initialState();

    activeAndroidDispatch = function (event, payload) {
      applyStateEvent(state, event, payload);
      emitter.emit(event, payload || {});
    };
    installDispatch();

    function callNative(method, arg) {
      if (typeof nativeBridge[method] !== 'function') return;
      if (arguments.length > 1) nativeBridge[method](arg);
      else nativeBridge[method]();
    }

    function abilities() {
      if (typeof nativeBridge.abilities !== 'function') return emptyAbilities();
      try {
        return JSON.parse(nativeBridge.abilities());
      } catch (e) {
        return emptyAbilities();
      }
    }

    function canSwap() {
      if (typeof nativeBridge.warm !== 'function' || typeof nativeBridge.swap !== 'function') return false;
      if (typeof nativeBridge.canSwap === 'function') {
        try { return Boolean(nativeBridge.canSwap()); } catch (e) { return false; }
      }
      return true;
    }

    function canKeep() {
      if (typeof nativeBridge.canKeep !== 'function') return false;
      try { return Boolean(nativeBridge.canKeep()); } catch (e) { return false; }
    }

    function kept() {
      if (typeof nativeBridge.kept !== 'function') return [];
      try {
        var raw = nativeBridge.kept();
        var list = typeof raw === 'string' ? JSON.parse(raw) : raw;
        return Array.isArray(list) ? list : [];
      } catch (e) {
        return [];
      }
    }

    function online() {
      if (typeof nativeBridge.online !== 'function') return true;
      try { return Boolean(nativeBridge.online()); } catch (e) { return true; }
    }

    return {
      platform: 'android',
      abilities: abilities,
      canSwap: canSwap,
      canKeep: canKeep,
      keep: function (item) {
        callNative('keep', typeof item === 'string' ? item : JSON.stringify(item || {}));
      },
      keepStop: function (key) {
        callNative('keepStop', key == null ? '' : String(key));
      },
      keepRemove: function (key) {
        callNative('keepRemove', key == null ? '' : String(key));
      },
      keepNow: function (key) {
        callNative('keepNow', key == null ? '' : String(key));
      },
      kept: kept,
      online: online,
      load: function (source) {
        state = initialState();
        state.state = 'loading';
        callNative('load', JSON.stringify(source || {}));
      },
      warm: function (source) {
        callNative('warm', source == null ? '' : JSON.stringify(source));
      },
      swap: function (source) {
        callNative('swap', JSON.stringify(source || {}));
      },
      play: function () { callNative('play'); },
      pause: function () { callNative('pause'); },
      seek: function (seconds) { callNative('seek', Number(seconds) || 0); },
      describe: function (words) { callNative('describe', JSON.stringify(words || {})); },
      stop: function () {
        callNative('stop');
        state = initialState();
      },
      setAudioTrack: function (idOrIndex) {
        callNative('setAudioTrack', idOrIndex == null ? '' : String(idOrIndex));
      },
      setSubtitleTrack: function (idOrIndex) {
        callNative('setSubtitleTrack', idOrIndex == null ? '' : String(idOrIndex));
      },
      setExternalSubtitle: function (url) {
        callNative('setExternalSubtitle', url == null ? '' : String(url));
      },
      setVolume: function (level) { callNative('setVolume', Math.max(0, Math.min(1, Number(level)))); },
      setMuted: function (muted) { callNative('setMuted', Boolean(muted)); },
      getState: function () { return cloneState(state); },
      on: emitter.on,
      off: emitter.off,
      exit: function () { callNative('exit'); },
      openServerSettings: function () { callNative('openServerSettings'); },
    };
  }

  // -------------------------------------------------------------------------
  // 2. Standard browser HTML5 <video> element adapter
  // -------------------------------------------------------------------------
  function probeBrowserAbilities(videoEl) {
    var probe = videoEl || (typeof document !== 'undefined' ? document.createElement('video') : null);
    var hasMse = typeof root.MediaSource !== 'undefined' && typeof root.MediaSource.isTypeSupported === 'function';

    function can(mime) {
      if (probe && typeof probe.canPlayType === 'function') {
        try {
          var r = probe.canPlayType(mime);
          if (r === 'probably' || r === 'maybe') return true;
        } catch (e) { /* ignore */ }
      }
      if (hasMse) {
        try {
          if (root.MediaSource.isTypeSupported(mime)) return true;
        } catch (e) { /* ignore */ }
      }
      return false;
    }

    function any(mimes) {
      for (var i = 0; i < mimes.length; i++) {
        if (can(mimes[i])) return true;
      }
      return false;
    }

    var containers = [];
    if (any(['video/x-matroska; codecs="avc1.42E01E"', 'video/x-matroska'])) containers.push('mkv');
    if (any(['video/mp4; codecs="avc1.42E01E"', 'video/mp4'])) containers.push('mp4');
    if (any(['video/mp2t; codecs="avc1.42E01E"', 'video/mp2t'])) containers.push('ts');
    if (any(['video/webm; codecs="vp9"', 'video/webm; codecs="vp8"', 'video/webm'])) containers.push('webm');

    var video = [];
    if (any(['video/mp4; codecs="avc1.42E01E"', 'video/mp4; codecs="avc1.640028"'])) video.push('h264');
    if (any(['video/mp4; codecs="hvc1.1.6.L93.B0"', 'video/mp4; codecs="hev1.1.6.L93.B0"'])) video.push('hevc');
    if (any(['video/mp4; codecs="av01.0.04M.08"', 'video/webm; codecs="av01.0.04M.08"'])) video.push('av1');
    if (any(['video/webm; codecs="vp9"', 'video/mp4; codecs="vp09.00.10.08"'])) video.push('vp9');

    var audio = [];
    if (any(['audio/mp4; codecs="mp4a.40.2"', 'audio/aac'])) audio.push('aac');
    if (any(['audio/mpeg'])) audio.push('mp3');
    if (any(['audio/mp4; codecs="ac-3"', 'audio/ac3'])) audio.push('ac3');
    if (any(['audio/mp4; codecs="ec-3"', 'audio/eac3'])) audio.push('eac3');
    if (any(['audio/mp4; codecs="dtsc"', 'audio/mp4; codecs="dtse"'])) audio.push('dts');
    if (any(['audio/mp4; codecs="mlpa"'])) audio.push('truehd');
    if (any(['audio/webm; codecs="opus"', 'audio/ogg; codecs="opus"', 'audio/mp4; codecs="opus"'])) audio.push('opus');
    if (any(['audio/flac', 'audio/mp4; codecs="flac"'])) audio.push('flac');
    if (any(['audio/webm; codecs="vorbis"', 'audio/ogg; codecs="vorbis"'])) audio.push('vorbis');

    var hdr = false;
    try {
      if (typeof root.matchMedia === 'function') {
        hdr = Boolean(root.matchMedia('(dynamic-range: high)').matches);
      }
    } catch (e) { hdr = false; }

    var height = 1080;
    try {
      if (root.screen && root.screen.width && root.screen.height) {
        var dpr = Number(root.devicePixelRatio) || 1;
        // A smaller window still plays Full HD; more than that is only worth it on a sharper screen.
        height = Math.min(root.screen.width, root.screen.height) * dpr > 1200 ? 2160 : 1080;
      }
    } catch (e) { height = 1080; }

    return {
      containers: containers,
      video: video,
      audio: audio,
      inside_subtitles: [],
      hdr: hdr,
      height: height,
    };
  }

  // How far the film is there already, in seconds. While it only loads, this grows as long as something comes in.
  function filledTo(video) {
    var ranges = video && video.buffered;
    if (!ranges) return undefined;
    var to = 0;
    for (var i = 0; i < ranges.length; i++) {
      if (ranges.start(i) <= video.currentTime + 1 && ranges.end(i) > to) to = ranges.end(i);
    }
    return to;
  }

  var SWAP_TIMEOUT_MS = 20000;
  var EMPTY_CHANNEL_S = 60;

  // A channel is a playlist that keeps growing. A browser that cannot read one itself, such as Firefox, is fed by hls.js, which
  // comes with the first channel. The TVs, the apps and most browsers never fetch it.
  var PLAYLIST = 'application/vnd.apple.mpegurl';
  var FEEDER_FILE = 'vendor/hls.min.js';
  // The internet can be gone for a moment, while there is still picture ahead. By itself hls.js gives up at once when nobody answers.
  var PATIENCE = {
    default: {
      maxTimeToFirstByteMs: 10000,
      maxLoadTimeMs: 60000,
      timeoutRetry: { maxNumRetry: 2, retryDelayMs: 0, maxRetryDelayMs: 0 },
      errorRetry: {
        maxNumRetry: 6,
        retryDelayMs: 1000,
        maxRetryDelayMs: 8000,
        shouldRetry: function (retry, count, isTimeout, answer, isWise) {
          return isWise || (count < retry.maxNumRetry && !(answer && answer.code));
        },
      },
    },
  };
  var FEEDER_SETTINGS = {
    liveDurationInfinity: true, // a channel has no end; only a line without a picture has
    ignorePlaylistParsingErrors: true, // through a relay a piece can have another address each time the playlist is read
    enableWorker: false, // the rules of the page allow no worker that is made on the spot
    backBufferLength: 30, // nobody goes back in a channel, and it may be on for a whole evening
    enableID3MetadataCues: false,
    enableEmsgMetadataCues: false,
    enableDateRangeMetadataCues: false,
    playlistLoadPolicy: PATIENCE,
    fragLoadPolicy: PATIENCE,
  };
  var feederAsked = null;

  function readsPlaylists(video) {
    try { return Boolean(video && video.canPlayType(PLAYLIST)); } catch (e) { return false; }
  }

  function canBeFed() {
    var source = root.ManagedMediaSource || root.MediaSource;
    try { return Boolean(source && source.isTypeSupported('video/mp4; codecs="avc1.42E01E,mp4a.40.2"')); } catch (e) { return false; }
  }

  function fetchFeeder() {
    if (!feederAsked) {
      feederAsked = new Promise(function (resolve, reject) {
        var script = hostDocument().createElement('script');
        script.src = FEEDER_FILE;
        script.onload = function () { resolve(root.Hls); };
        script.onerror = function () {
          feederAsked = null;
          reject(new Error('hls.js did not come'));
        };
        hostDocument().head.appendChild(script);
      });
    }
    return feederAsked;
  }

  function hasBufferedAt(video, sec) {
    var ranges = video && video.buffered;
    if (!ranges || !ranges.length) return false;
    for (var i = 0; i < ranges.length; i++) {
      if (ranges.start(i) <= sec + 0.5 && ranges.end(i) >= sec + 0.5) return true;
    }
    return false;
  }

  function hostDocument() {
    if (root && root.document) return root.document;
    return typeof document !== 'undefined' ? document : null;
  }

  function browserCanSwap(videoEl) {
    if (!videoEl) return false;
    var doc = hostDocument();
    if (!doc || typeof doc.createElement !== 'function') return false;
    var nav = (root && root.navigator) || (typeof navigator !== 'undefined' ? navigator : null);
    var ua = nav && nav.userAgent ? String(nav.userAgent) : '';
    if (/iPhone|iPod/i.test(ua)) return false;
    return true;
  }

  function placeBehind(ref, node) {
    var parent = ref && ref.parentNode;
    if (!parent || !node) return;
    if (node.parentNode === parent && node.nextSibling === ref) return;
    if (typeof parent.insertBefore === 'function') parent.insertBefore(node, ref);
    else if (typeof ref.before === 'function') ref.before(node);
  }

  function detachNode(node) {
    if (!node || !node.parentNode) return;
    if (typeof node.parentNode.removeChild === 'function') node.parentNode.removeChild(node);
    else if (typeof node.remove === 'function') node.remove();
  }

  function createHtml5Player(videoEl) {
    var emitter = createEmitter();
    var state = initialState();
    var doc = hostDocument();
    var video = videoEl || (doc ? doc.createElement('video') : null);
    var spare = null;
    var parked = null;
    var wired = [];
    var warmUrl = null;
    var warmStart = 0;
    var warmReady = false;
    var spareCanPlay = false;
    var swapJob = null;
    var swapSeq = 0;
    var externalTrackEl = null;
    var activeTrack = null;
    var pendingStart = 0;
    var pendingPart = 0;
    var wantPlaying = false;
    var isChannel = false;
    var feeder = null;
    var feedSeq = 0;
    var wantVolume = video && typeof video.volume === 'number' ? video.volume : 1;
    var wantMuted = video && typeof video.muted === 'boolean' ? video.muted : false;
    var lastDescribe = null;
    var api = null;

    function syncMediaPlaybackState() {
      var session = root.navigator && root.navigator.mediaSession;
      if (!session || !lastDescribe) return;
      try {
        session.playbackState = state.state === 'playing' ? 'playing' : 'paused';
      } catch (e) { /* ignore */ }
    }

    function setState(next) {
      if (state.state === next) return;
      state.state = next;
      state.paused = next !== 'playing' && next !== 'buffering';
      syncMediaPlaybackState();
      emitter.emit('state', { state: next });
    }

    function emitTime() {
      if (!video) return;
      var current = isFinite(video.currentTime) ? video.currentTime : 0;
      var dur = isFinite(video.duration) ? video.duration : 0;
      state.currentTime = current;
      state.duration = dur;
      emitter.emit('time', { currentTime: current, duration: dur });
    }

    function emitTracks() {
      if (!video) return;
      var audio = [];
      if (video.audioTracks) {
        for (var i = 0; i < video.audioTracks.length; i++) {
          var a = video.audioTracks[i];
          audio.push({
            id: a.id ? ('web:' + a.id) : ('web:' + i),
            index: i,
            language: a.language || '',
            label: a.label || a.language || ('Audio ' + (i + 1)),
            active: Boolean(a.enabled),
          });
        }
      }
      var subtitles = [];
      if (video.textTracks) {
        for (var j = 0; j < video.textTracks.length; j++) {
          var t = video.textTracks[j];
          subtitles.push({
            id: t.id ? ('web:' + t.id) : ('web:' + j),
            index: j,
            language: t.language || '',
            label: t.label || t.language || ('Subtitle ' + (j + 1)),
            active: t.mode === 'hidden' || t.mode === 'showing',
          });
        }
      }
      state.audioTracks = audio;
      state.subtitleTracks = subtitles;
      emitter.emit('tracks', { audio: audio, subtitles: subtitles });
    }

    function emitCurrentCue() {
      if (!activeTrack || !activeTrack.cues || !video) {
        emitter.emit('cue', { text: '', duration: 0 });
        return;
      }
      var target = video.currentTime || 0;
      var lines = [];
      for (var i = 0; i < activeTrack.cues.length; i++) {
        var cue = activeTrack.cues[i];
        if (target >= cue.startTime && target <= cue.endTime && cue.text) {
          lines.push(cue.text);
        }
      }
      emitter.emit('cue', { text: lines.join('\n'), duration: 0 });
    }

    function bindTrack(track) {
      if (activeTrack) activeTrack.oncuechange = null;
      activeTrack = track || null;
      if (video && video.textTracks) {
        for (var i = 0; i < video.textTracks.length; i++) {
          video.textTracks[i].mode = video.textTracks[i] === activeTrack ? 'hidden' : 'disabled';
        }
      }
      if (activeTrack) {
        activeTrack.oncuechange = emitCurrentCue;
        emitCurrentCue();
      } else {
        emitter.emit('cue', { text: '', duration: 0 });
      }
    }

    function clearExternalTrack() {
      if (externalTrackEl) detachNode(externalTrackEl);
      externalTrackEl = null;
    }

    function matchTrackIndex(list, idOrIndex) {
      var str = String(idOrIndex);
      for (var i = 0; i < list.length; i++) {
        if (list[i].id === str) return i;
      }
      if (/^\d+$/.test(str)) {
        var n = parseInt(str, 10);
        if (n >= 0 && n < list.length) return n;
      }
      return -1;
    }

    // What the browser shows of it outside of the page: the media keys of a keyboard, the top bar, a locked screen.
    // Play and pause work on the active video element even after a swap; the page hears of them through the video.
    var CARD_KEYS = { seekbackward: 'rewind', seekforward: 'fastForward' };

    function describe(words) {
      lastDescribe = words && words.title ? words : null;
      var session = root.navigator && root.navigator.mediaSession;
      if (!session) return;
      var about = lastDescribe;
      try {
        session.metadata = about && typeof root.MediaMetadata === 'function'
          ? new root.MediaMetadata({
            title: about.title,
            artist: about.line || '',
            artwork: about.picture ? [{ src: about.picture }] : [],
          })
          : null;
      } catch (e) { /* a browser without cards */ }
      try {
        session.setActionHandler('play', about ? function () { if (api) api.play(); } : null);
      } catch (e) { /* a button this browser does not know */ }
      try {
        session.setActionHandler('pause', about ? function () { if (api) api.pause(); } : null);
      } catch (e) { /* a button this browser does not know */ }
      Object.keys(CARD_KEYS).forEach(function (name) {
        try {
          session.setActionHandler(name, about && !about.isLive ? function () {
            emitter.emit('key', { action: CARD_KEYS[name] });
          } : null);
        } catch (e) { /* a button this browser does not know */ }
      });
      try {
        session.playbackState = about ? (state.state === 'playing' ? 'playing' : 'paused') : 'none';
      } catch (e) { /* ignore */ }
    }

    function cancelSwap() {
      if (!swapJob) return;
      clearTimeout(swapJob.timer);
      swapJob = null;
      swapSeq += 1;
    }

    function releaseSpare() {
      var old = spare;
      spare = null;
      warmUrl = null;
      warmStart = 0;
      warmReady = false;
      spareCanPlay = false;
      if (!old) return;
      try { old.pause(); } catch (e) {}
      old.muted = true;
      detachNode(old);
      try { old.removeAttribute('src'); old.load(); } catch (e) {}
      parked = old;
    }

    function targetSwapTime(job) {
      if (job && job.seekedTo != null) return job.seekedTo;
      if (video && (state.state === 'playing' || state.state === 'paused' || state.state === 'buffering') && isFinite(video.currentTime)) {
        return video.currentTime;
      }
      if (job && isFinite(job.opts.startTime) && job.opts.startTime >= 0) return Number(job.opts.startTime);
      return isFinite(state.currentTime) ? state.currentTime : 0;
    }

    function prepareSpareElement(el) {
      el.muted = true;
      el.playsInline = true;
      if (typeof el.setAttribute === 'function') {
        el.setAttribute('playsinline', '');
        el.setAttribute('aria-hidden', 'true');
        el.setAttribute('tabindex', '-1');
      }
      if (el.style) {
        el.style.pointerEvents = 'none';
      }
    }

    function ensureSpare() {
      if (spare) return spare;
      var currentDoc = hostDocument();
      if (parked) {
        spare = parked;
        parked = null;
      } else if (currentDoc && typeof currentDoc.createElement === 'function') {
        spare = currentDoc.createElement('video');
        wireVideo(spare);
      }
      if (spare) prepareSpareElement(spare);
      return spare;
    }

    function failSwap(code, message) {
      if (!swapJob) return;
      clearTimeout(swapJob.timer);
      swapJob = null;
      releaseSpare();
      emitter.emit('swapfailed', {
        code: code || 'SWAP_FAILED',
        message: message || 'Swap failed',
      });
    }

    function promoteSpare() {
      var oldVideo = video;
      var newVideo = spare;
      var vol = oldVideo && typeof oldVideo.volume === 'number' ? oldVideo.volume : wantVolume;
      var mut = oldVideo && typeof oldVideo.muted === 'boolean' ? oldVideo.muted : wantMuted;
      spare = null;
      warmUrl = null;
      warmStart = 0;
      warmReady = false;
      spareCanPlay = false;
      if (oldVideo) {
        oldVideo.muted = true;
        try { oldVideo.pause(); } catch (e) {}
      }
      if (oldVideo && oldVideo.parentNode && newVideo.parentNode !== oldVideo.parentNode) {
        placeBehind(oldVideo, newVideo);
      }
      newVideo.volume = vol;
      newVideo.muted = mut;
      if (newVideo.style) newVideo.style.pointerEvents = '';
      if (typeof newVideo.removeAttribute === 'function') {
        newVideo.removeAttribute('aria-hidden');
        newVideo.removeAttribute('tabindex');
      }
      video = newVideo;
      if (oldVideo) {
        detachNode(oldVideo);
        try { oldVideo.removeAttribute('src'); oldVideo.load(); } catch (e) {}
        parked = oldVideo;
      }
    }

    function commitSwap(job, isPlaying) {
      if (swapJob !== job || !spare) return;
      clearTimeout(job.timer);
      swapJob = null;
      clearExternalTrack();
      bindTrack(null);
      promoteSpare();

      if (job.opts && job.opts.subtitleUrl && api) api.setExternalSubtitle(job.opts.subtitleUrl);
      var cur = isFinite(video.currentTime) ? video.currentTime : 0;
      var dur = isFinite(video.duration) ? video.duration : 0;
      var nextState = isPlaying ? 'playing' : 'paused';
      state.currentTime = cur;
      state.duration = dur;
      state.state = nextState;
      state.paused = !isPlaying;
      wantPlaying = isPlaying;
      describe(job.opts && job.opts.title ? job.opts : lastDescribe);

      emitter.emit('swapped', { currentTime: cur });
      emitTracks();
      emitTime();
      emitter.emit('state', { state: nextState });
    }

    function checkSwapReady() {
      var job = swapJob;
      if (!job || job.finalizing || !spare) return;
      var hasMeta = warmReady || (typeof spare.readyState === 'number' && spare.readyState >= 1);
      var hasData = spareCanPlay || (typeof spare.readyState === 'number' && spare.readyState >= 3);
      if (!hasMeta || !hasData || spare.seeking) return;

      var target = targetSwapTime(job);
      var cur = isFinite(spare.currentTime) ? spare.currentTime : 0;
      var diff = cur - target;
      if ((diff < -0.5 || diff > 0.3) && job.reseekCount < 3) {
        job.reseekCount += 1;
        var bufferedHere = hasBufferedAt(spare, target);
        if (!bufferedHere) spareCanPlay = false;
        try { spare.currentTime = target; } catch (e) {}
        if (spare.seeking) return;
        cur = isFinite(spare.currentTime) ? spare.currentTime : 0;
        diff = cur - target;
        if (diff < -0.5 || diff > 0.3) return;
        if (!bufferedHere && !(typeof spare.readyState === 'number' && spare.readyState >= 3)) return;
      }

      var shouldPlay = ((state.state === 'idle' && !job.pausedByUser) || wantPlaying) && job.opts.autoplay !== false;
      job.finalizing = true;
      if (!shouldPlay) {
        commitSwap(job, false);
        return;
      }
      var p;
      try { p = spare.play(); } catch (e) {
        failSwap('SWAP_PLAY_FAILED', String((e && e.message) || e || 'Swap play failed'));
        return;
      }
      if (p && typeof p.then === 'function') {
        p.then(function () {
          if (swapJob !== job) return;
          var shouldStillPlay = ((state.state === 'idle' && !job.pausedByUser) || wantPlaying) && job.opts.autoplay !== false;
          if (!shouldStillPlay) {
            try { spare.pause(); } catch (e) {}
          }
          commitSwap(job, shouldStillPlay);
        }, function (err) {
          if (swapJob !== job) return;
          failSwap('SWAP_PLAY_FAILED', String((err && err.message) || err || 'Swap play failed'));
        });
      } else {
        commitSwap(job, true);
      }
    }

    function startPlaying(isWanted) {
      var p = video.play();
      if (p && typeof p.catch === 'function') {
        p.catch(function (err) {
          if (isWanted && !isWanted(err)) return;
          emitter.emit('error', { code: 'AUTOPLAY_BLOCKED', message: String(err && err.message || err) });
        });
      }
    }

    function stopFeeding() {
      feedSeq += 1;
      var old = feeder;
      feeder = null;
      if (old) old.destroy();
    }

    function feed(url) {
      var seq = feedSeq;
      // An address holds a login, so an error only says what went wrong.
      function fail(code) {
        if (seq !== feedSeq) return;
        stopFeeding();
        setState('error');
        emitter.emit('error', { code: code, message: 'Playback error' });
      }
      fetchFeeder().then(function (Hls) {
        if (seq !== feedSeq) return;
        feeder = new Hls(FEEDER_SETTINGS);
        feeder.on(Hls.Events.ERROR, function (name, data) {
          var status = data.response && data.response.code;
          if (data.fatal) fail('HLS_' + data.details + (status ? '_' + status : ''));
        });
        feeder.loadSource(url);
        feeder.attachMedia(video);
        if (wantPlaying) startPlaying(function (err) { return seq === feedSeq && !(err && err.name === 'AbortError'); });
      }).catch(function () { fail('HLS_MISSING'); });
    }

    function wireVideo(el) {
      if (!el || wired.indexOf(el) >= 0) return;
      wired.push(el);
      el.addEventListener('loadedmetadata', function () {
        // A channel with nothing to show is no error: the provider sends a few seconds of black. A real one has no end.
        if (el === video && isChannel && video.duration > 0 && video.duration <= EMPTY_CHANNEL_S) {
          wantPlaying = false;
          setState('ended');
          emitter.emit('ended', {});
          return;
        }
        if (el === video) {
          // The place as a part of the film wins: only now is it known how long this one is.
          if (pendingPart > 0 && video.duration > 0 && isFinite(video.duration)) pendingStart = pendingPart * video.duration;
          pendingPart = 0;
          if (pendingStart > 0) {
            try { video.currentTime = pendingStart; } catch (e) { /* live stream */ }
            pendingStart = 0;
          }
          setState('ready');
          emitTracks();
          emitTime();
          return;
        }
        if (el === spare) {
          warmReady = true;
          var target = swapJob ? targetSwapTime(swapJob) : warmStart;
          if (target > 0 && Math.abs((spare.currentTime || 0) - target) > 0.2) {
            try { spare.currentTime = target; } catch (e) {}
          }
          if (swapJob) checkSwapReady();
        }
      });
      el.addEventListener('canplay', function () {
        if (el === spare) {
          spareCanPlay = true;
          if (swapJob) checkSwapReady();
        }
      });
      el.addEventListener('canplaythrough', function () {
        if (el === spare) {
          spareCanPlay = true;
          if (swapJob) checkSwapReady();
        }
      });
      el.addEventListener('seeked', function () {
        if (el === spare && swapJob) checkSwapReady();
      });
      el.addEventListener('playing', function () {
        if (el === video) {
          wantPlaying = true;
          setState('playing');
        }
      });
      el.addEventListener('pause', function () {
        if (el === video && !video.ended && !video.error && state.state !== 'idle' && state.state !== 'error') {
          wantPlaying = false;
          setState('paused');
        }
      });
      el.addEventListener('waiting', function () {
        if (el === video) setState('buffering');
      });
      el.addEventListener('timeupdate', function () {
        if (el === video) emitTime();
      });
      el.addEventListener('ended', function () {
        if (el === video) {
          wantPlaying = false;
          setState('ended');
          emitter.emit('ended', {});
        }
      });
      el.addEventListener('error', function () {
        if (el === video) {
          var err = video.error;
          setState('error');
          emitter.emit('error', {
            code: err ? String(err.code) : 'MEDIA_ERR_UNKNOWN',
            message: (err && err.message) || 'Playback error',
          });
          return;
        }
        if (el === spare) {
          if (swapJob) {
            var serr = spare.error;
            failSwap(
              serr ? String(serr.code) : 'MEDIA_ERR_UNKNOWN',
              (serr && serr.message) || 'Playback error'
            );
          } else if (warmUrl) {
            releaseSpare();
          }
        }
      });
    }

    if (video) wireVideo(video);

    api = {
      platform: 'web',
      abilities: function () { return probeBrowserAbilities(video); },
      canPlayLive: function () { return readsPlaylists(video) || canBeFed(); },
      canSwap: function () { return browserCanSwap(video); },
      warm: function (source) {
        if (!browserCanSwap(video)) return;
        if (source == null || !source.url) {
          if (!swapJob) releaseSpare();
          return;
        }
        if (swapJob) return;
        var targetTime = Math.max(0, Number(source.startTime) || 0);
        var el = ensureSpare();
        if (!el) return;
        el.muted = true;
        placeBehind(video, el);
        if (warmUrl === source.url) {
          warmStart = targetTime;
          if (warmReady && !hasBufferedAt(el, targetTime)) {
            spareCanPlay = false;
            try { el.currentTime = targetTime; } catch (e) {}
          }
          return;
        }
        warmUrl = source.url;
        warmStart = targetTime;
        warmReady = false;
        spareCanPlay = false;
        try { el.pause(); } catch (e) {}
        el.preload = 'auto';
        el.src = source.url;
        el.load();
      },
      swap: function (source) {
        if (!browserCanSwap(video)) return;
        cancelSwap();
        var opts = source || {};
        var url = opts.url || '';
        var el = ensureSpare();
        if (!el || !url) {
          emitter.emit('swapfailed', { code: 'SWAP_FAILED', message: 'Swap failed' });
          return;
        }
        var job = {
          id: ++swapSeq,
          opts: opts,
          url: url,
          timer: null,
          seekedTo: null,
          reseekCount: 0,
          finalizing: false,
          pausedByUser: false,
        };
        swapJob = job;
        job.timer = setTimeout(function () {
          if (swapJob !== job) return;
          failSwap('SWAP_TIMEOUT', 'Swap timed out');
        }, SWAP_TIMEOUT_MS);

        el.muted = true;
        placeBehind(video, el);
        var start = targetSwapTime(job);
        if (warmUrl === url) {
          warmStart = start;
          if (warmReady) {
            if (Math.abs((el.currentTime || 0) - start) > 0.3 && !hasBufferedAt(el, start)) {
              spareCanPlay = false;
              try { el.currentTime = start; } catch (e) {}
            }
            checkSwapReady();
          }
          return;
        }
        warmUrl = url;
        warmStart = start;
        warmReady = false;
        spareCanPlay = false;
        try { el.pause(); } catch (e) {}
        el.preload = 'auto';
        el.src = url;
        el.load();
      },
      load: function (source) {
        if (!video) return;
        cancelSwap();
        stopFeeding();
        var opts = source || {};
        var url = opts.url || '';
        clearExternalTrack();
        bindTrack(null);
        pendingStart = Math.max(0, Number(opts.startTime) || 0);
        pendingPart = Number(opts.startPart) || 0;
        wantPlaying = opts.autoplay !== false;
        isChannel = Boolean(opts.isLive);
        setState('loading');
        describe(opts);
        if (spare && warmUrl && url && warmUrl === url) {
          var wasReady = warmReady;
          promoteSpare();
          if (opts.subtitleUrl) api.setExternalSubtitle(opts.subtitleUrl);
          if (wasReady) {
            if (pendingPart > 0 && video.duration > 0 && isFinite(video.duration)) pendingStart = pendingPart * video.duration;
            pendingPart = 0;
            if (pendingStart >= 0 && Math.abs((video.currentTime || 0) - pendingStart) > 0.5) {
              try { video.currentTime = pendingStart; } catch (e) { /* live stream */ }
            }
            pendingStart = 0;
            setState('ready');
            emitTracks();
            emitTime();
          }
        } else {
          releaseSpare();
          if (isChannel && !readsPlaylists(video)) {
            feed(url);
            return;
          }
          video.src = url;
          video.load();
          if (opts.subtitleUrl) api.setExternalSubtitle(opts.subtitleUrl);
        }
        if (opts.autoplay !== false) startPlaying();
      },
      play: function () {
        if (!video) return;
        wantPlaying = true;
        if (swapJob) swapJob.pausedByUser = false;
        var p = video.play();
        if (p && typeof p.catch === 'function') p.catch(function () {});
      },
      pause: function () {
        wantPlaying = false;
        if (swapJob) swapJob.pausedByUser = true;
        if (video) video.pause();
      },
      seek: function (seconds) {
        if (!video) return;
        var target = Math.max(0, Number(seconds) || 0);
        video.currentTime = target;
        emitTime();
        if (activeTrack) emitCurrentCue();
        if (swapJob) {
          if (state.state === 'error' || state.state === 'idle') swapJob.seekedTo = target;
          swapJob.reseekCount = 0;
          warmStart = target;
          if (spare && warmReady && !swapJob.finalizing) {
            if (!hasBufferedAt(spare, target)) spareCanPlay = false;
            try { spare.currentTime = target; } catch (e) {}
          }
        }
      },
      describe: describe,
      stop: function () {
        cancelSwap();
        stopFeeding();
        releaseSpare();
        if (!video) return;
        wantPlaying = false;
        describe(null);
        video.pause();
        clearExternalTrack();
        bindTrack(null);
        video.removeAttribute('src');
        video.load();
        state = initialState();
        emitter.emit('state', { state: 'idle' });
      },
      setAudioTrack: function (idOrIndex) {
        if (!video || !video.audioTracks) return;
        var idx = matchTrackIndex(state.audioTracks, idOrIndex);
        if (idx < 0) return;
        for (var i = 0; i < video.audioTracks.length; i++) {
          video.audioTracks[i].enabled = (i === idx);
        }
        emitTracks();
      },
      setSubtitleTrack: function (idOrIndex) {
        if (!video || !video.textTracks) return;
        if (idOrIndex == null || idOrIndex === '') {
          bindTrack(null);
          emitTracks();
          return;
        }
        var idx = matchTrackIndex(state.subtitleTracks, idOrIndex);
        if (idx >= 0 && video.textTracks[idx]) {
          bindTrack(video.textTracks[idx]);
          emitTracks();
        }
      },
      setExternalSubtitle: function (url) {
        var currentDoc = hostDocument();
        if (!video || !currentDoc) return;
        clearExternalTrack();
        if (!url) {
          bindTrack(null);
          emitTracks();
          return;
        }
        externalTrackEl = currentDoc.createElement('track');
        externalTrackEl.kind = 'subtitles';
        externalTrackEl.src = url;
        externalTrackEl.default = true;
        externalTrackEl.addEventListener('load', function () {
          bindTrack(externalTrackEl.track);
          emitTracks();
        });
        video.appendChild(externalTrackEl);
      },
      setVolume: function (level) {
        wantVolume = Math.max(0, Math.min(1, Number(level)));
        if (video) video.volume = wantVolume;
      },
      setMuted: function (muted) {
        wantMuted = Boolean(muted);
        if (video) video.muted = wantMuted;
      },
      getState: function () {
        state.filled = filledTo(video);
        return cloneState(state);
      },
      on: emitter.on,
      off: emitter.off,
      exit: function () { /* Browser tab cannot close itself */ },
      openServerSettings: function () { /* Browser uses URL bar directly */ },
    };

    Object.defineProperty(api, 'element', {
      get: function () { return video; },
      enumerable: true,
    });

    return api;
  }

  // -------------------------------------------------------------------------
  // Auto-detect active shell or fall back to HTML5 <video>
  // -------------------------------------------------------------------------
  function connect(options) {
    var opts = options || {};
    if (root.CouchAndroid) {
      return createAndroidPlayer(root.CouchAndroid);
    }
    if (root.CouchTizenHost) {
      return root.CouchTizenHost;
    }
    return createHtml5Player(opts.video);
  }

  root.CouchBridge = {
    connect: connect,
    createAndroidPlayer: createAndroidPlayer,
    createHtml5Player: createHtml5Player,
    probeBrowserAbilities: probeBrowserAbilities,
    on: shared.on,
    off: shared.off,
  };
})(typeof window !== 'undefined' ? window : (typeof global !== 'undefined' ? global : this));
