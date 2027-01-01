/* Server-hosted Samsung Tizen TV runtime (served from <server>/t56/js/tizen.js).
 * Plain ES5 so it runs natively on Tizen 4.0 (Chromium 56) and newer without transpiling.
 *
 * Because Samsung TVs cannot self-update their installed .wgt package, everything that may
 * ever change lives here on the server:
 * - Samsung AVPlay adapter behind the shared CouchPlayer interface (window.CouchTizenHost / window.CouchPlayer)
 * - Per-year Samsung TV abilities() (no DTS since 2018; AV1 from 2020/Tizen 5.5; panel via webapis.productinfo)
 * - Remote key registration and routing (Back 10009, Exit 10182, media keys)
 * - Multitasking hide/resume handling
 * - Latest offline/setup words and overlay styles pushed to window.CouchShell.cacheOffline()
 */
(function (root) {
  'use strict';

  var START_JUMP_MS = 3000; // some models never answer a jump before they play

  var OFFLINE_CACHE_PAYLOAD = {
    strings: {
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
    },
    css:
      '.shell-overlay{background:#000000;color:#ffffff;font-family:Figtree,sans-serif;font-size:32px;line-height:1.35;}' +
      '.shell-overlay .shell-box{width:1120px;padding:0 40px;}' +
      '.shell-overlay h1{margin:0 0 20px 0;font-size:54px;font-weight:600;line-height:1.15;color:#ffffff;}' +
      '.shell-overlay .shell-hint{margin:0 0 44px 0;font-size:32px;font-weight:400;color:#a3a3a3;}' +
      '.shell-overlay .shell-field{display:block;width:100%;height:92px;padding:0 32px;margin:0;border:0;border-radius:12px;background:#1c1c1c;color:#ffffff;font-family:Figtree,sans-serif;font-size:36px;font-weight:600;outline:none;}' +
      '.shell-overlay .shell-field.shell-focus,.shell-overlay .shell-field:focus{background:#ffffff;color:#000000;}' +
      '.shell-overlay .shell-error{min-height:48px;margin:22px 0 34px 0;font-size:30px;font-weight:600;color:#d2d2d2;}' +
      '.shell-overlay .shell-actions{display:flex;align-items:center;}' +
      '.shell-overlay .shell-actions>*+*{margin-left:24px;}' +
      '.shell-overlay .shell-btn{display:inline-flex;align-items:center;justify-content:center;height:76px;padding:0 42px;margin:0;border:0;border-radius:12px;background:rgba(255,255,255,0.16);color:#ffffff;font-family:Figtree,sans-serif;font-size:32px;font-weight:600;outline:none;cursor:default;}' +
      '.shell-overlay .shell-btn-quiet{background:transparent;color:#a3a3a3;}' +
      '.shell-overlay .shell-btn.shell-focus,.shell-overlay .shell-btn:focus{background:#ffffff;color:#000000;}',
  };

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
      has: function (event) {
        return Boolean(listeners[event] && listeners[event].length);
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

  function getAvPlay() {
    return (root.webapis && root.webapis.avplay) ? root.webapis.avplay : null;
  }

  function safeParseExtra(extra) {
    if (!extra) return {};
    if (typeof extra === 'string') {
      try { return JSON.parse(extra); } catch (e) { return {}; }
    }
    return extra;
  }

  // Official Samsung Tizen TV platform version -> model year mapping
  // (Samsung Smart TV Web Engine Specifications).
  function yearFromTizenVersion(verStr) {
    var v = parseFloat(verStr);
    if (!isFinite(v)) return 0;
    if (v >= 10.0) return 2026;
    if (v >= 9.0) return 2025;
    if (v >= 8.0) return 2024;
    if (v >= 7.0) return 2023;
    if (v >= 6.5) return 2022;
    if (v >= 6.0) return 2021;
    if (v >= 5.5) return 2020;
    if (v >= 5.0) return 2019;
    if (v >= 4.0) return 2018;
    if (v >= 3.0) return 2017;
    return 2016;
  }

  function detectModelYear() {
    try {
      if (root.tizen && root.tizen.systeminfo &&
          typeof root.tizen.systeminfo.getCapability === 'function') {
        var cap = root.tizen.systeminfo.getCapability('http://tizen.org/feature/platform.version');
        var yCap = yearFromTizenVersion(cap);
        if (yCap) return yCap;
      }
    } catch (e) { /* non-Tizen environment */ }

    var ua = (root.navigator && root.navigator.userAgent) ? String(root.navigator.userAgent) : '';
    var tzMatch = ua.match(/Tizen\s+(\d+(?:\.\d+)?)/i);
    if (tzMatch) {
      var yUa = yearFromTizenVersion(tzMatch[1]);
      if (yUa) return yUa;
    }
    var chMatch = ua.match(/Chrome\/(\d+)/i);
    if (chMatch) {
      var ch = parseInt(chMatch[1], 10);
      if (ch >= 120) return 2025;
      if (ch >= 108) return 2024;
      if (ch >= 94) return 2023;
      if (ch >= 85) return 2022;
      if (ch >= 76) return 2021;
      if (ch >= 69) return 2020;
      if (ch >= 63) return 2019;
      return 2018;
    }
    return 2018;
  }

  function detectSamsungAbilities() {
    var year = detectModelYear();
    var containers = ['mkv', 'mp4', 'ts', 'webm'];
    // Samsung 2020 TV Video Specifications (Tizen 5.5+) added AV1.
    var video = year >= 2020
      ? ['h264', 'hevc', 'av1', 'vp9']
      : ['h264', 'hevc', 'vp9'];
    // Samsung removed DTS support starting with 2018 models (Tizen 4.0).
    // TrueHD and video-container FLAC are not supported by Samsung TV AVPlay.
    var audio = year < 2018
      ? ['aac', 'mp3', 'ac3', 'eac3', 'dts', 'opus', 'vorbis']
      : ['aac', 'mp3', 'ac3', 'eac3', 'opus', 'vorbis'];
    // Samsung General Specifications Table 3: SubRip (.srt) internal/external subtitles.
    var insideSubtitles = ['srt'];

    var height = 1080;
    var isUhd = false;
    var pi = (root.webapis && root.webapis.productinfo) ? root.webapis.productinfo : null;
    try {
      if (pi && typeof pi.is8KPanelSupported === 'function' && pi.is8KPanelSupported()) {
        height = 4320;
        isUhd = true;
      } else if (pi && typeof pi.isUdPanelSupported === 'function' && pi.isUdPanelSupported()) {
        height = 2160;
        isUhd = true;
      }
    } catch (e) { /* keep 1080 default */ }

    var hdr = isUhd;
    try {
      if (root.webapis && root.webapis.avinfo &&
          typeof root.webapis.avinfo.isHdrTvSupport === 'function') {
        hdr = Boolean(root.webapis.avinfo.isHdrTvSupport());
      }
    } catch (e) { /* fall back to panel UHD capability */ }

    var abilities = {
      containers: containers,
      video: video,
      audio: audio,
      inside_subtitles: insideSubtitles,
      hdr: hdr,
      height: height,
    };
    // Before Tizen 6.5 a file with more than 32 tracks (picture, sounds, subtitles and fonts
    // together) does not open at all.
    if (year < 2022) abilities.tracks = 32;
    return abilities;
  }

  function createAvPlayPlayer(options) {
    var opts = options || {};
    var onVideoVisibility = typeof opts.onVideoVisibility === 'function'
      ? opts.onVideoVisibility
      : function () {};
    var onExit = typeof opts.onExit === 'function' ? opts.onExit : function () {};
    var onOpenServerSettings = typeof opts.onOpenServerSettings === 'function'
      ? opts.onOpenServerSettings
      : function () {};
    var emitter = createEmitter();

    var state = {
      state: 'idle',
      currentTime: 0,
      duration: 0,
      paused: true,
      audioTracks: [],
      subtitleTracks: [],
    };
    var audioEntries = [];
    var subtitleEntries = [];
    var loadSeq = 0;
    var lastTimeEmit = 0;
    var activeAudioId = null;
    var activeSubtitleId = null;

    function setState(next) {
      if (state.state === next) return;
      state.state = next;
      state.paused = next !== 'playing' && next !== 'buffering';
      emitter.emit('state', { state: next });
    }

    function avState(av) {
      try { return av.getState(); } catch (e) { return 'NONE'; }
    }

    function resolveTrack(entries, idOrIndex) {
      var str = String(idOrIndex);
      for (var i = 0; i < entries.length; i++) {
        if (entries[i].track.id === str) return entries[i];
      }
      if (/^\d+$/.test(str)) {
        var n = parseInt(str, 10);
        if (n >= 0 && n < entries.length) return entries[n];
      }
      return null;
    }

    function emitTracks(av) {
      var audio = [];
      var subtitles = [];
      audioEntries = [];
      subtitleEntries = [];
      try {
        var list = av.getTotalTrackInfo() || [];
        for (var i = 0; i < list.length; i++) {
          var item = list[i];
          var extra = safeParseExtra(item.extra_info);
          var streamIndex = Number(item.index);
          var id = 'av:' + streamIndex;
          if (item.type === 'AUDIO') {
            var aIdx = audio.length;
            var aLang = extra.language || extra.track_lang || '';
            var aTrack = {
              id: id,
              index: aIdx,
              language: aLang,
              label: aLang || ('Audio ' + (aIdx + 1)),
              active: activeAudioId !== null ? activeAudioId === id : aIdx === 0,
            };
            audio.push(aTrack);
            audioEntries.push({ streamIndex: streamIndex, track: aTrack });
          } else if (item.type === 'TEXT') {
            var tIdx = subtitles.length;
            var tLang = extra.track_lang || extra.language || '';
            var tTrack = {
              id: id,
              index: tIdx,
              language: tLang,
              label: tLang || ('Subtitle ' + (tIdx + 1)),
              active: activeSubtitleId !== null && activeSubtitleId === id,
            };
            subtitles.push(tTrack);
            subtitleEntries.push({ streamIndex: streamIndex, track: tTrack });
          }
        }
      } catch (e) {
        /* Some streams expose no track metadata */
      }
      state.audioTracks = audio;
      state.subtitleTracks = subtitles;
      emitter.emit('tracks', { audio: audio, subtitles: subtitles });
    }

    function downloadSubtitle(url, callback) {
      if (!url) { callback(null); return; }
      if (!/^https?:\/\//i.test(url)) { callback(url); return; }
      if (!root.tizen || !root.tizen.download || typeof root.tizen.DownloadRequest !== 'function') {
        callback(null, new Error('Tizen Download API unavailable'));
        return;
      }
      try {
        var req = new root.tizen.DownloadRequest(url, 'wgt-private-tmp');
        root.tizen.download.start(req, {
          oncompleted: function (_id, fullPath) { callback(fullPath); },
          onfailed: function (err) { callback(null, err || new Error('Subtitle download failed')); },
          oncanceled: function () { callback(null, new Error('Subtitle download canceled')); },
        });
      } catch (e) {
        callback(null, e);
      }
    }

    function stopAndClose() {
      loadSeq += 1;
      var av = getAvPlay();
      if (av) {
        var st = avState(av);
        if (st !== 'NONE') {
          try { av.stop(); } catch (e) { /* ignore */ }
          try { av.close(); } catch (e) { /* ignore */ }
        }
      }
      activeAudioId = null;
      activeSubtitleId = null;
      audioEntries = [];
      subtitleEntries = [];
      onVideoVisibility(false);
      state.currentTime = 0;
      state.duration = 0;
      state.filled = undefined;
      state.audioTracks = [];
      state.subtitleTracks = [];
      emitter.emit('cue', { text: '', duration: 0 });
      setState('idle');
    }

    function configure4k(av) {
      try {
        if (root.webapis && root.webapis.productinfo &&
            typeof root.webapis.productinfo.isUdPanelSupported === 'function' &&
            root.webapis.productinfo.isUdPanelSupported()) {
          av.setStreamingProperty('SET_MODE_4K', 'TRUE');
        }
      } catch (e) { /* ignore on FHD panels or emulator */ }
    }

    function load(source) {
      var optsLoad = source || {};
      stopAndClose();
      var seq = loadSeq;
      var av = getAvPlay();
      if (!av) {
        setState('error');
        emitter.emit('error', { code: 'AVPLAY_UNAVAILABLE', message: 'Samsung AVPlay is not available in this browser.' });
        return;
      }
      if (!optsLoad.url) {
        setState('error');
        emitter.emit('error', { code: 'NO_MEDIA_URL', message: 'Missing media URL.' });
        return;
      }

      setState('loading');
      onVideoVisibility(true);

      try {
        av.open(String(optsLoad.url));
        av.setDisplayRect(0, 0, 1920, 1080);
        av.setDisplayMethod('PLAYER_DISPLAY_MODE_LETTER_BOX');
        configure4k(av);

        av.setListener({
          onbufferingstart: function () {
            if (seq !== loadSeq) return;
            setState('buffering');
          },
          // How far the film is there, in seconds. Samsung only says how far this one piece is, so it counts as a second.
          onbufferingprogress: function (percent) {
            if (seq !== loadSeq) return;
            state.filled = state.currentTime + (Number(percent) || 0) / 100;
          },
          onbufferingcomplete: function () {
            if (seq !== loadSeq) return;
            var cur = avState(av);
            if (cur === 'PLAYING') setState('playing');
            else if (cur === 'PAUSED') setState('paused');
          },
          oncurrentplaytime: function (ms) {
            if (seq !== loadSeq) return;
            var now = Date.now();
            if (now - lastTimeEmit < 250) return;
            lastTimeEmit = now;
            state.currentTime = (Number(ms) || 0) / 1000;
            emitter.emit('time', { currentTime: state.currentTime, duration: state.duration });
          },
          onstreamcompleted: function () {
            if (seq !== loadSeq) return;
            try { av.stop(); } catch (e) { /* required by Samsung docs */ }
            setState('ended');
            emitter.emit('cue', { text: '', duration: 0 });
            emitter.emit('ended', {});
          },
          onsubtitlechange: function (duration, text) {
            if (seq !== loadSeq) return;
            emitter.emit('cue', {
              text: text ? String(text) : '',
              duration: (Number(duration) || 0) / 1000,
            });
          },
          onerror: function (errType) {
            if (seq !== loadSeq) return;
            setState('error');
            emitter.emit('error', { code: String(errType || 'AVPLAY_ERROR'), message: String(errType || 'Playback error') });
          },
          onerrormsg: function (errType, errMsg) {
            if (seq !== loadSeq) return;
            setState('error');
            emitter.emit('error', { code: String(errType || 'AVPLAY_ERROR'), message: String(errMsg || errType || 'Playback error') });
          },
          onevent: function () {},
          ondrmevent: function () {},
        });

        var startSeconds = Number(optsLoad.startPart) > 0 ? 0 : Number(optsLoad.startTime) || 0;
        if (startSeconds > 0 && !optsLoad.live) {
          try { av.seekTo(Math.round(startSeconds * 1000)); } catch (e) { /* ignore if unsupported in IDLE */ }
        }

        function doPrepare() {
          if (seq !== loadSeq) return;
          av.prepareAsync(function () {
            if (seq !== loadSeq) return;
            try { state.duration = (Number(av.getDuration()) || 0) / 1000; } catch (e) { state.duration = 0; }
            setState('ready');
            var hasBegun = false;
            var begin = function (at) {
              if (hasBegun || seq !== loadSeq) return;
              hasBegun = true;
              state.currentTime = at;
              emitter.emit('time', { currentTime: state.currentTime, duration: state.duration });
              if (optsLoad.autoplay === false) return;
              try {
                av.play();
                setState('playing');
                emitTracks(av);
              } catch (playErr) {
                setState('error');
                emitter.emit('error', { code: 'AVPLAY_PLAY_FAILED', message: String(playErr) });
              }
            };
            var part = Number(optsLoad.startPart) || 0;
            if (!(part > 0) || !(state.duration > 0) || optsLoad.live) { begin(state.currentTime); return; }
            // Straight to the saved place: only now is it known how long this file is. When the TV cannot,
            // the film begins at the start and the page asks for the jump once it plays.
            var target = part * state.duration;
            try {
              av.seekTo(Math.round(target * 1000), function () { begin(target); }, function () { begin(0); });
              root.setTimeout(function () { begin(0); }, START_JUMP_MS);
            } catch (e) { begin(0); }
          }, function (prepErr) {
            if (seq !== loadSeq) return;
            setState('error');
            emitter.emit('error', { code: 'AVPLAY_PREPARE_FAILED', message: String(prepErr || 'Failed to prepare stream') });
          });
        }

        if (optsLoad.subtitleUrl) {
          downloadSubtitle(String(optsLoad.subtitleUrl), function (localPath) {
            if (seq !== loadSeq) return;
            if (localPath) {
              try { av.setExternalSubtitlePath(localPath); } catch (e) { /* continue without external sub */ }
            }
            doPrepare();
          });
        } else {
          doPrepare();
        }
      } catch (err) {
        onVideoVisibility(false);
        setState('error');
        emitter.emit('error', { code: 'AVPLAY_OPEN_FAILED', message: String(err && err.message || err) });
      }
    }

    function play() {
      var av = getAvPlay();
      if (!av) return;
      var st = avState(av);
      if (st === 'READY' || st === 'PAUSED') {
        try {
          av.play();
          setState('playing');
          if (!state.audioTracks.length && !state.subtitleTracks.length) emitTracks(av);
        } catch (e) {
          emitter.emit('error', { code: 'AVPLAY_PLAY_FAILED', message: String(e) });
        }
      }
    }

    function pause() {
      var av = getAvPlay();
      if (!av) return;
      if (avState(av) === 'PLAYING') {
        try {
          av.pause();
          setState('paused');
        } catch (e) { /* ignore */ }
      }
    }

    function seek(seconds) {
      var av = getAvPlay();
      if (!av) return;
      var st = avState(av);
      if (st !== 'IDLE' && st !== 'READY' && st !== 'PLAYING' && st !== 'PAUSED') return;
      var target = Math.max(0, Number(seconds) || 0);
      if (state.duration > 0) target = Math.min(state.duration - 0.5, target);
      if (target < 0) target = 0;
      try {
        av.seekTo(Math.round(target * 1000), function () {
          state.currentTime = target;
          emitter.emit('time', { currentTime: state.currentTime, duration: state.duration });
        }, function () {
          // The film goes on where it was. A player that really broke says so by itself.
          emitter.emit('time', { currentTime: state.currentTime, duration: state.duration });
        });
      } catch (e) { /* ignore invalid state */ }
    }

    function setAudioTrack(idOrIndex) {
      var av = getAvPlay();
      if (!av) return;
      var st = avState(av);
      if (st !== 'PLAYING' && st !== 'PAUSED') return;
      var match = resolveTrack(audioEntries, idOrIndex);
      if (!match) return;
      try {
        av.setSelectTrack('AUDIO', match.streamIndex);
        activeAudioId = match.track.id;
        emitTracks(av);
      } catch (e) {
        emitter.emit('error', { code: 'AVPLAY_TRACK_FAILED', message: String(e) });
      }
    }

    function setSubtitleTrack(idOrIndex) {
      var av = getAvPlay();
      if (!av) return;
      var st = avState(av);
      if (idOrIndex === null || idOrIndex === undefined || idOrIndex === '') {
        activeSubtitleId = null;
        try { av.setSilentSubtitle(true); } catch (e) { /* ignore */ }
        emitter.emit('cue', { text: '', duration: 0 });
        if (st === 'PLAYING' || st === 'PAUSED') emitTracks(av);
        return;
      }
      if (st !== 'PLAYING' && st !== 'PAUSED') return;
      var match = resolveTrack(subtitleEntries, idOrIndex);
      if (!match) return;
      try {
        av.setSilentSubtitle(false);
        av.setSelectTrack('TEXT', match.streamIndex);
        activeSubtitleId = match.track.id;
        emitTracks(av);
      } catch (e) {
        emitter.emit('error', { code: 'AVPLAY_SUBTITLE_FAILED', message: String(e) });
      }
    }

    function setExternalSubtitle(url) {
      var av = getAvPlay();
      if (!av) return;
      if (!url) {
        setSubtitleTrack(null);
        return;
      }
      var seq = loadSeq;
      downloadSubtitle(String(url), function (localPath, err) {
        if (seq !== loadSeq) return;
        if (!localPath) {
          emitter.emit('error', { code: 'SUBTITLE_DOWNLOAD_FAILED', message: String(err || 'Subtitle download failed') });
          return;
        }
        try {
          av.setSilentSubtitle(false);
          av.setExternalSubtitlePath(localPath);
        } catch (e) {
          emitter.emit('error', { code: 'AVPLAY_SUBTITLE_FAILED', message: String(e) });
        }
      });
    }

    function setSubtitleOffset(seconds) {
      var av = getAvPlay();
      if (!av) return;
      var st = avState(av);
      if (st !== 'PLAYING' && st !== 'PAUSED') return;
      try { av.setSubtitlePosition(Math.round((Number(seconds) || 0) * 1000)); } catch (e) { /* ignore */ }
    }

    return {
      platform: 'tizen',
      abilities: detectSamsungAbilities,
      load: load,
      play: play,
      pause: pause,
      seek: seek,
      stop: stopAndClose,
      setAudioTrack: setAudioTrack,
      setSubtitleTrack: setSubtitleTrack,
      setExternalSubtitle: setExternalSubtitle,
      setSubtitleOffset: setSubtitleOffset,
      setVolume: function () { /* Samsung TV hardware volume buttons control volume */ },
      setMuted: function () { /* Samsung TV hardware mute button controls mute */ },
      getState: function () {
        return {
          state: state.state,
          currentTime: state.currentTime,
          duration: state.duration,
          paused: state.paused,
          filled: state.filled,
          audioTracks: state.audioTracks.slice(),
          subtitleTracks: state.subtitleTracks.slice(),
        };
      },
      on: emitter.on,
      off: emitter.off,
      exit: onExit,
      openServerSettings: onOpenServerSettings,
      _emitKey: function (action) { emitter.emit('key', { action: action }); },
      _hasKeyListeners: function () { return emitter.has('key'); },
      handleHidden: function () {
        if (state.state !== 'idle') stopAndClose();
      },
    };
  }

  root.CouchAvPlay = {
    create: createAvPlayPlayer,
    detectAbilities: detectSamsungAbilities,
  };

  // Boot the server-served Tizen runtime when loaded inside the thin packaged loader.
  var shell = root.CouchShell;
  if (!shell) return;

  if (typeof shell.cacheOffline === 'function') {
    shell.cacheOffline(OFFLINE_CACHE_PAYLOAD);
  }

  var player = createAvPlayPlayer({
    onVideoVisibility: function (on) {
      if (typeof document !== 'undefined' && document.documentElement) {
        document.documentElement.classList.toggle('has-video', Boolean(on));
      }
    },
    onExit: function () {
      if (typeof shell.exit === 'function') shell.exit();
    },
    onOpenServerSettings: function () {
      if (typeof shell.openServerSettings === 'function') shell.openServerSettings();
    },
  });

  root.CouchTizenHost = player;
  root.CouchPlayer = player;
  if (typeof shell._attachPlayer === 'function') {
    shell._attachPlayer(player);
  }

  // Register Samsung TV remote keys (server-maintained list).
  var KEYS_TO_REGISTER = [
    'MediaPlayPause',
    'MediaPlay',
    'MediaPause',
    'MediaStop',
    'MediaRewind',
    'MediaFastForward',
    'MediaTrackPrevious',
    'MediaTrackNext',
    'Caption',
    'Exit',
    // Live TV like any other TV: a number on the remote goes to that channel, CH up and down zap, the list key opens the channels.
    // They reach the page as ordinary key presses.
    'ChannelUp',
    'ChannelDown',
    'ChannelList',
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9',
  ];
  // One name a TV does not know and it refuses the whole batch: so only what this one has, and one by one when it still says no.
  function registerKeys(device) {
    var known = [];
    try { known = device.getSupportedKeys().map(function (key) { return key.name; }); } catch (e) { /* it does not tell */ }
    var names = KEYS_TO_REGISTER.filter(function (name) { return !known.length || known.indexOf(name) !== -1; });
    var oneByOne = function () {
      names.forEach(function (name) {
        try { device.registerKey(name); } catch (e) { /* unsupported key */ }
      });
    };
    if (typeof device.registerKeyBatch !== 'function') { oneByOne(); return; }
    try { device.registerKeyBatch(names, function () {}, oneByOne); } catch (e) { oneByOne(); }
  }
  try {
    if (root.tizen && root.tizen.tvinputdevice) registerKeys(root.tizen.tvinputdevice);
  } catch (e) { /* non-Tizen browser */ }

  if (root.__couchTizenRuntimeBound || typeof document === 'undefined') return;
  root.__couchTizenRuntimeBound = true;

  var KEY_BACK = 10009;
  var KEY_MAP = {
    10009: 'back',
    10182: 'exit',
    10252: 'playPause',
    415: 'play',
    19: 'pause',
    413: 'stop',
    412: 'rewind',
    417: 'fastForward',
    10232: 'previous',
    10233: 'next',
    10221: 'subtitles',
  };

  function dispatchEscapeToApp() {
    try {
      root.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'Escape',
        code: 'Escape',
        keyCode: 27,
        which: 27,
        bubbles: true,
        cancelable: true,
      }));
    } catch (e) {
      var legacy = document.createEvent('Event');
      legacy.initEvent('keydown', true, true);
      legacy.key = 'Escape';
      legacy.keyCode = 27;
      legacy.which = 27;
      root.dispatchEvent(legacy);
    }
  }

  document.addEventListener('keydown', function (event) {
    if (typeof shell.isOverlayActive === 'function' && shell.isOverlayActive()) return;
    var code = event.keyCode;
    var action = KEY_MAP[code];
    if (!action) return;

    if (action === 'exit') {
      event.preventDefault();
      if (typeof shell.exit === 'function') shell.exit();
      return;
    }

    if (code === KEY_BACK) {
      event.preventDefault();
      if (player._hasKeyListeners()) {
        player._emitKey('back');
      } else {
        dispatchEscapeToApp();
      }
      return;
    }

    event.preventDefault();
    if (player._hasKeyListeners()) {
      player._emitKey(action);
    } else {
      var st = player.getState().state;
      if (action === 'play') player.play();
      else if (action === 'pause') player.pause();
      else if (action === 'stop') player.stop();
      else if (action === 'playPause') {
        if (st === 'playing') player.pause();
        else if (st === 'paused' || st === 'ready') player.play();
      }
    }
  });

  // Multitasking: stop AVPlay when hidden; show offline screen if TV lost gateway on resume.
  document.addEventListener('visibilitychange', function () {
    if (document.hidden) {
      player.handleHidden();
      return;
    }
    try {
      if (root.webapis && root.webapis.network &&
          typeof root.webapis.network.isConnectedToGateway === 'function' &&
          !root.webapis.network.isConnectedToGateway() &&
          typeof shell.showOffline === 'function') {
        shell.showOffline();
      }
    } catch (e) { /* ignore */ }
  });
})(typeof window !== 'undefined' ? window : (typeof global !== 'undefined' ? global : this));
