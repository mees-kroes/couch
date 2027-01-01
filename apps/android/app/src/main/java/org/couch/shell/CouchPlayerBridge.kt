package org.couch.shell

import android.app.ActivityManager
import android.content.Context
import android.hardware.display.DisplayManager
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Display
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.annotation.OptIn
import androidx.core.content.pm.PackageInfoCompat
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.ParserException
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.Tracks
import androidx.media3.common.VideoSize
import androidx.media3.common.text.CueGroup
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.audio.AudioCapabilities
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.MediaPeriod
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.MergingMediaSource
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.exoplayer.source.preload.PreloadException
import androidx.media3.exoplayer.source.preload.PreloadMediaSource
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector
import androidx.media3.exoplayer.upstream.DefaultBandwidthMeter
import androidx.media3.ui.PlayerView
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.util.Locale

/**
 * Media3 ExoPlayer backend exposed to the Couch WebView behind the shared
 * CouchPlayer interface (window.CouchAndroid -> window.__couchPlayerDispatch).
 *
 * Uses only the device's hardware video decoders and platform audio decoders/passthrough
 * (zero bundled software decoder extensions; nothing ever converts video or sound).
 */
@OptIn(UnstableApi::class)
open class CouchPlayerBridge(
    private val context: Context,
    private val isTv: Boolean,
    private val playerView: PlayerView,
    @Volatile private var webView: WebView,
    private val onVideoVisible: (Boolean) -> Unit,
    private val onExit: () -> Unit,
    private val onOpenServerSettings: () -> Unit,
    private val getUpdateWaiting: () -> String? = { null },
    private val getUpdatesAllowed: () -> Boolean = { false },
    private val canListenVoice: () -> Boolean = { false },
    private val onListenVoice: (String) -> Unit = {},
    private val onStopListeningVoice: () -> Unit = {},
    private val onLookForUpdate: ((String) -> Unit) -> Unit = {},
    private val onPlaybackMetaChanged: () -> Unit = {},
    private val resolveKeptMedia: (String) -> KeptPlayable? = { null },
    private val verifyKeptStillPresent: (String) -> Boolean = { true },
    private val resolveKeptSubtitleUrl: (String) -> String? = { null },
    private val onShowKeyboard: () -> Unit = {},
) {
    protected val mainHandler = Handler(Looper.getMainLooper())
    @Volatile
    protected var released: Boolean = false
    private var hostStopped: Boolean = false
    private var exoPlayer: ExoPlayer? = null
    private var playerLoadControl: DefaultLoadControl? = null
    private var preloadTrackSelector: DefaultTrackSelector? = null
    private var activePreloadedSource: PreloadMediaSource? = null
    private var currentUrl: String? = null
    private var currentKeptKey: String? = null
    private var currentSubtitleUrl: String? = null
    private var currentIsLive: Boolean = false
    private var currentIsTrailer: Boolean = false
    private var currentWords: FilmWords? = null
    private var hasReachedReady: Boolean = false
    private var isHibernated: Boolean = false
    private var hibernatedPositionMs: Long = C.TIME_UNSET
    private var wakingPaused: Boolean = false
    private var videoWidth: Int = 0
    private var videoHeight: Int = 0
    private var videoPixelRatio: Float = 1f
    private var lastVolume: Float = 1f
    private var isMuted: Boolean = false
    @Volatile
    private var lastEmittedState: String = "idle"
    private var subtitleOffsetMs: Long = 0L

    // A film that says it plays and stands still. While it is opened again the page is not told that it stopped.
    private val stillWatch = StillWatch(if (isTv) StillWatch.TV_STILL_MS else StillWatch.PHONE_STILL_MS)
    private var isOpenedAgain: Boolean = false

    // When live TV was paused: after a while it goes on with what is on now.
    private var livePausedAtMs: Long = 0L

    // Where to begin, as a part of the film. Above zero as long as the player does not know how long the file is.
    private var startPart: Double = 0.0
    private var playsAfterStart: Boolean = true

    // What the player keeps of the film behind the picture. Fixed when a player is made.
    private var behindMs: Int = 0

    // What the film that is on now wants kept. Less than `behindMs` when a heavy one took over from a light one.
    private var filmBehindMs: Int = 0
    private val bufferBytes: Int = PlayPlan.bufferBytes(Runtime.getRuntime().maxMemory())

    // Seamless version warm-up and swap on the single ExoPlayer via Media3 PreloadMediaSource.
    private val isLowRamDevice: Boolean =
        (context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager)?.isLowRamDevice == true
    private val swapCoordinator = SwapCoordinator(isTv = isTv, isLowRamDevice = isLowRamDevice)
    private val livePreloads = HashMap<Long, LivePreload>()
    private var pendingSwapSpec: PendingSwapSpec? = null
    @Volatile
    private var mainFilmSnapshot: MainFilmState = MainFilmState.NONE
    private var filmGeneration: Long = 0L
    private var lastKnownPositionMs: Long = 0L
    private var oldFilmBroken: Boolean = false
    private var oldFilmStill: Boolean = false
    private var isTakingOver: Boolean = false
    private var awaitingSwapReady: Boolean = false
    private var emittedTracksSinceTakeover: Boolean = false

    private data class PendingSwapSpec(
        val url: String,
        val keptKey: String?,
        val subtitleUrl: String?,
        val words: FilmWords?,
        val startPart: Double,
        val startMs: Long,
        val autoplay: Boolean,
        val fileBytes: Long,
        val lengthMs: Long,
    )

    private class LivePreload(
        val slotId: Long,
        val url: String,
        val startMs: Long,
        val fileBytes: Long,
        val fileDurationMs: Long,
        val allocator: CountingAllocator,
        val source: PreloadMediaSource,
        @Volatile var phase: SwapPhase,
    ) {
        @Volatile
        var released: Boolean = false

        @Volatile
        var usedByPlayer: Boolean = false
    }

    private val timeTicker = object : Runnable {
        override fun run() {
            if (released) return
            val p = exoPlayer ?: return
            if (p.playbackState == Player.STATE_READY || p.playbackState == Player.STATE_BUFFERING) {
                emitTime(p)
            }
            if (p.isPlaying) {
                mainHandler.postDelayed(this, 250L)
                val advice = stillWatch.look(SystemClock.elapsedRealtime(), p.currentPosition)
                if (!stillWatch.isStandingStill) oldFilmStill = false
                refreshMainSnapshot()
                help(p, advice)
            } else {
                refreshMainSnapshot()
                if (isLoadingOn(p)) {
                    mainHandler.postDelayed(this, LOADING_TICK_MS)
                }
            }
        }
    }

    private val swapTicker = object : Runnable {
        override fun run() {
            if (released || swapCoordinator.phase == SwapPhase.IDLE) return
            val snap = refreshMainSnapshot()
            applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
            scheduleSwapMaintenance()
        }
    }

    private val warmIdleExpiry = Runnable {
        if (released || !swapCoordinator.isWarming()) return@Runnable
        val snap = refreshMainSnapshot()
        applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
        scheduleSwapMaintenance()
    }

    private val swapTimeoutRunnable = Runnable {
        if (released || !swapCoordinator.isSwapping()) return@Runnable
        val snap = refreshMainSnapshot()
        applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
        scheduleSwapMaintenance()
    }

    /** It wants to go on and only waits for the next piece. The page looks at `filled` to see whether anything comes in. */
    private fun isLoadingOn(p: ExoPlayer): Boolean =
        p.playbackState == Player.STATE_BUFFERING && p.playWhenReady && hasReachedReady && !wakingPaused

    /** Every video chip knows H.264. Without one (an emulator, an odd box) the software decoders of Android are all there is. */
    private val hasVideoChip: Boolean by lazy {
        try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                !info.isEncoder && isHardwareVideoDecoder(info) &&
                    info.supportedTypes.any { it.equals(MimeTypes.VIDEO_H264, ignoreCase = true) }
            }
        } catch (_: Exception) {
            true
        }
    }

    // Restrict video codecs to the device's own hardware decoders: software video only where there is no chip for it at all.
    private val hardwareVideoOnlySelector = MediaCodecSelector { mimeType, requiresSecureDecoder, requiresTunnelingDecoder ->
        val all = MediaCodecSelector.DEFAULT.getDecoderInfos(mimeType, requiresSecureDecoder, requiresTunnelingDecoder)
        if (hasVideoChip && mimeType.startsWith("video/", ignoreCase = true)) {
            all.filter { it.hardwareAccelerated && !it.softwareOnly }
        } else {
            all
        }
    }

    private fun ensurePlayer(wantedBehindMs: Int = behindMs): ExoPlayer {
        exoPlayer?.let { if (wantedBehindMs == behindMs) return it else releasePlayer() }
        behindMs = wantedBehindMs
        val renderersFactory = CouchRenderers(context)
            .setExtensionRendererMode(DefaultRenderersFactory.EXTENSION_RENDERER_MODE_OFF)
            .setMediaCodecSelector(hardwareVideoOnlySelector)
        val loadControl = DefaultLoadControl.Builder()
            .setTargetBufferBytes(bufferBytes)
            .setBackBuffer(behindMs, true)
            .build()
        val audioAttributes = AudioAttributes.Builder()
            .setUsage(C.USAGE_MEDIA)
            .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
            .build()
        val player = ExoPlayer.Builder(context, renderersFactory)
            .setLoadControl(loadControl)
            .setAudioAttributes(audioAttributes, true)
            .setHandleAudioBecomingNoisy(true)
            .build()
        player.volume = if (isMuted) 0f else lastVolume
        player.addListener(playerListener)
        if (BuildConfig.DEBUG) player.addAnalyticsListener(SwitchWatch())
        playerView.setKeepContentOnPlayerReset(false)
        playerView.player = player
        // Couch renders text subtitles in .player-words; PlayerView's subtitleView is shown only for bitmap cues (PGS/VobSub).
        playerView.subtitleView?.visibility = View.GONE
        playerLoadControl = loadControl
        exoPlayer = player
        return player
    }

    fun attachWebView(next: WebView) {
        webView = next
    }

    fun isPlaybackActive(): Boolean {
        if (awaitingSwapReady) return true
        val st = lastEmittedState
        return st == "loading" || st == "buffering" || st == "playing" || st == "ready"
    }

    fun hasActiveMedia(): Boolean {
        val p = exoPlayer
        return currentUrl != null || (p != null && p.playbackState != Player.STATE_IDLE)
    }

    fun currentPlaybackKind(): PlaybackKind {
        val p = exoPlayer
        return PhonePlaybackPolicy.playbackKind(
            hasUrl = currentUrl != null,
            isTrailer = currentIsTrailer,
            hasPlayer = p != null,
            awaitingSwapReady = awaitingSwapReady,
            playWhenReady = p?.playWhenReady == true,
            lastEmittedState = lastEmittedState,
            isHibernated = isHibernated,
            isPlaying = p?.isPlaying == true,
            isBuffering = p?.playbackState == Player.STATE_BUFFERING,
            hasReachedReady = hasReachedReady,
        )
    }

    fun isPlayingNow(): Boolean {
        val p = exoPlayer ?: return false
        if (isHibernated) return false
        if (awaitingSwapReady) return p.playWhenReady
        return p.isPlaying || (p.playWhenReady && p.playbackState == Player.STATE_BUFFERING && hasReachedReady)
    }

    fun currentVideoAspectRatio(): AspectRatio =
        PhonePlaybackPolicy.clampAspectRatio(videoWidth, videoHeight, videoPixelRatio)

    /** What the page told of the film. Null when nothing is loaded, or by a page that does not tell it yet. */
    fun filmWords(): FilmWords? = currentWords

    /** The film as the card in the top bar shows it. */
    fun cardMoment(isOnScreen: Boolean): CardMoment {
        val p = exoPlayer
        val length = p?.duration ?: C.TIME_UNSET
        return CardMoment(
            state = MediaCardPolicy.stateOf(
                isTv = isTv,
                isOnScreen = isOnScreen,
                hasFilm = currentUrl != null,
                playback = currentPlaybackKind(),
                isWaiting = p?.playbackState == Player.STATE_BUFFERING,
                isTrailer = currentIsTrailer,
            ),
            placeMs = when {
                isHibernated && hibernatedPositionMs > 0L -> hibernatedPositionMs
                else -> p?.currentPosition?.coerceAtLeast(0L) ?: 0L
            },
            lengthMs = if (currentIsLive || length == C.TIME_UNSET || length < 0L) 0L else length,
        )
    }

    /** A press on the card, on earbuds or in the small window. The page hears of it through the player itself. */
    fun press(button: FilmButton) {
        when (button) {
            FilmButton.PLAY -> play()
            FilmButton.PAUSE -> pause()
            FilmButton.PLAY_OR_PAUSE -> togglePlayPause()
            FilmButton.BACK -> seekRelative(-PhonePlaybackPolicy.PIP_SEEK_STEP_MS)
            FilmButton.FORWARD -> seekRelative(PhonePlaybackPolicy.PIP_SEEK_STEP_MS)
        }
    }

    private val playerListener = object : Player.Listener {
        override fun onRenderedFirstFrame() {
            swapLog {
                val counters = exoPlayer?.videoDecoderCounters?.also { it.ensureUpdated() }
                "picture of ${exoPlayer?.currentPosition}, ${counters?.skippedOutputBufferCount} worked through before it"
            }
            // Once a picture is on the surface, keep it across swap/reopen resets so there is no black flash.
            if (currentUrl != null) {
                playerView.setKeepContentOnPlayerReset(true)
            }
        }

        override fun onPlaybackStateChanged(playbackState: Int) {
            val p = exoPlayer ?: return
            if (isTakingOver) return
            when (playbackState) {
                Player.STATE_IDLE -> {
                    if (!awaitingSwapReady && !oldFilmBroken && !isHibernated && !isOpenedAgain) {
                        emitState("idle")
                    }
                }
                Player.STATE_BUFFERING -> {
                    if (!awaitingSwapReady && !wakingPaused) {
                        emitState("buffering")
                    }
                    if (swapCoordinator.isSwapping()) {
                        val snap = refreshMainSnapshot()
                        applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
                        scheduleSwapMaintenance()
                        return
                    }
                }
                Player.STATE_READY -> {
                    val hadStartPart = startPart > 0.0
                    if (hadStartPart && goToStart(p, isLastChance = true)) {
                        refreshMainSnapshot()
                        onPlaybackMetaChanged()
                        return
                    }
                    val wasAwaitingSwap = awaitingSwapReady
                    awaitingSwapReady = false
                    hasReachedReady = true
                    wakingPaused = false
                    if (wasAwaitingSwap) {
                        if (!emittedTracksSinceTakeover) {
                            emittedTracksSinceTakeover = true
                            emitTracks(p.currentTracks)
                            if (failsUnseen(p.currentTracks)) return
                        }
                        applyCues(p.currentCues, emitEmpty = false)
                    }
                    emitTime(p)
                    if (hadStartPart) {
                        p.playWhenReady = playsAfterStart
                    }
                    emitState(if (p.isPlaying) "playing" else "paused")
                }
                Player.STATE_ENDED -> {
                    awaitingSwapReady = false
                    wakingPaused = false
                    mainHandler.removeCallbacks(timeTicker)
                    if (swapCoordinator.isSwapping()) {
                        applySwapAction(swapCoordinator.onOldFilmEnded())
                        scheduleSwapMaintenance()
                    }
                    emitState("ended")
                    playerView.subtitleView?.setCues(null)
                    playerView.subtitleView?.visibility = View.GONE
                    dispatch("cue", JSONObject().put("text", "").put("duration", 0))
                    dispatch("ended", JSONObject())
                }
            }
            refreshMainSnapshot()
            onPlaybackMetaChanged()
        }

        override fun onIsPlayingChanged(isPlaying: Boolean) {
            val p = exoPlayer ?: return
            if (isTakingOver) return
            if (awaitingSwapReady && !isPlaying) return
            mainHandler.removeCallbacks(timeTicker)
            if (isPlaying) {
                wakingPaused = false
                oldFilmStill = false
                stillWatch.goesOn()
                emitState("playing")
                mainHandler.post(timeTicker)
            } else if (p.playbackState == Player.STATE_READY) {
                emitState("paused")
            } else if (isLoadingOn(p)) {
                mainHandler.post(timeTicker)
            }
            refreshMainSnapshot()
            onPlaybackMetaChanged()
        }

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            val p = exoPlayer ?: return
            if (isTakingOver) return
            livePausedAtMs = if (playWhenReady) 0L else SystemClock.elapsedRealtime()
            if (awaitingSwapReady) {
                refreshMainSnapshot()
                onPlaybackMetaChanged()
                return
            }
            // Paused or going on while the next piece is being fetched: onIsPlayingChanged says nothing then.
            if (p.playbackState == Player.STATE_BUFFERING && hasReachedReady && !wakingPaused) {
                emitState(if (playWhenReady) "buffering" else "paused")
                mainHandler.removeCallbacks(timeTicker)
                if (playWhenReady) mainHandler.post(timeTicker)
            }
            val snap = refreshMainSnapshot()
            if (swapCoordinator.phase != SwapPhase.IDLE) {
                applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
                scheduleSwapMaintenance()
            }
            onPlaybackMetaChanged()
        }

        override fun onPositionDiscontinuity(
            oldPosition: Player.PositionInfo,
            newPosition: Player.PositionInfo,
            reason: Int,
        ) {
            if (isTakingOver) return
            val snap = refreshMainSnapshot()
            if (swapCoordinator.phase != SwapPhase.IDLE) {
                applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
                scheduleSwapMaintenance()
            }
            onPlaybackMetaChanged()
        }

        override fun onVideoSizeChanged(videoSize: VideoSize) {
            if (isTakingOver) return
            if (videoSize.width > 0 && videoSize.height > 0) {
                videoWidth = videoSize.width
                videoHeight = videoSize.height
                videoPixelRatio = videoSize.pixelWidthHeightRatio
                onPlaybackMetaChanged()
            }
        }

        override fun onTimelineChanged(timeline: Timeline, reason: Int) {
            if (isTakingOver) return
            exoPlayer?.let { goToStart(it, isLastChance = false) }
            refreshMainSnapshot()
            endEmptyChannel(timeline)
        }

        override fun onTracksChanged(tracks: Tracks) {
            if (isTakingOver) return
            if (awaitingSwapReady && tracks.isEmpty) return
            emittedTracksSinceTakeover = true
            emitTracks(tracks)
            failsUnseen(tracks)
        }

        override fun onCues(cueGroup: CueGroup) {
            if (isTakingOver || awaitingSwapReady) return
            applyCues(cueGroup, emitEmpty = true)
        }

        override fun onPlayerError(error: PlaybackException) {
            // Live TV that stood still for a while: the place where it was is gone from the server. Go on with what is on now.
            if (currentIsLive && error.errorCode == PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW) {
                exoPlayer?.let {
                    it.seekToDefaultPosition()
                    it.prepare()
                }
                return
            }
            if (swapCoordinator.isSwapping()) {
                // No error event for the old film while a swap is on its way; keep the last picture and take over ASAP.
                oldFilmBroken = true
                mainHandler.removeCallbacks(timeTicker)
                playerView.setKeepContentOnPlayerReset(true)
                val snap = refreshMainSnapshot()
                applySwapAction(
                    swapCoordinator.onOldFilmError(
                        SystemClock.elapsedRealtime(),
                        error.errorCodeName,
                        PlayPlan.whyOf(error),
                        snap,
                    ),
                )
                scheduleSwapMaintenance()
                return
            }
            awaitingSwapReady = false
            val keptKey = currentKeptKey
            if (keptKey != null && isIoPlaybackError(error)) {
                val gen = filmGeneration
                val fallbackCode = error.errorCodeName
                val fallbackMsg = PlayPlan.whyOf(error)
                Thread {
                    if (released) return@Thread
                    val stillThere = try { verifyKeptStillPresent(keptKey) } catch (_: Exception) { true }
                    if (released) return@Thread
                    mainHandler.post {
                        if (released || filmGeneration != gen) return@post
                        if (!stillThere) {
                            fail("KEPT_GONE", "Kept file is missing")
                        } else {
                            fail(fallbackCode, fallbackMsg)
                        }
                    }
                }.start()
                return
            }
            fail(error.errorCodeName, PlayPlan.whyOf(error))
        }
    }

    private fun applyCues(cueGroup: CueGroup, emitEmpty: Boolean) {
        val hasBitmap = cueGroup.cues.any { it.bitmap != null }
        val text = if (hasBitmap) {
            ""
        } else {
            cueGroup.cues
                .mapNotNull { it.text?.toString()?.trim() }
                .filter { it.isNotEmpty() }
                .joinToString("\n")
        }
        if (!hasBitmap && text.isEmpty() && !emitEmpty) return
        playerView.subtitleView?.visibility = if (hasBitmap) View.VISIBLE else View.GONE
        if (hasBitmap) {
            playerView.subtitleView?.setCues(cueGroup.cues)
            if (emitEmpty) dispatch("cue", JSONObject().put("text", "").put("duration", 0))
            return
        }
        val payload = JSONObject().put("text", text).put("duration", 0)
        if (subtitleOffsetMs > 0L && text.isNotEmpty()) {
            val gen = filmGeneration
            mainHandler.postDelayed({
                if (!released && filmGeneration == gen) dispatch("cue", payload)
            }, subtitleOffsetMs)
        } else {
            dispatch("cue", payload)
        }
    }

    private fun isIoPlaybackError(error: PlaybackException): Boolean =
        error.errorCode == PlaybackException.ERROR_CODE_IO_FILE_NOT_FOUND ||
            error.errorCode == PlaybackException.ERROR_CODE_IO_NO_PERMISSION ||
            error.errorCode == PlaybackException.ERROR_CODE_IO_UNSPECIFIED ||
            error.errorCode == PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE

    private fun fail(code: String, message: String, immediate: Boolean = false) {
        hasReachedReady = false
        wakingPaused = false
        isHibernated = false
        isOpenedAgain = false
        oldFilmBroken = true
        mainHandler.removeCallbacks(timeTicker)
        if (immediate) {
            if (lastEmittedState != "error") {
                lastEmittedState = "error"
                dispatchImmediate("state", JSONObject().put("state", "error"))
            }
            dispatchImmediate("error", JSONObject().put("code", code).put("message", message))
        } else {
            emitState("error")
            dispatch("error", JSONObject().put("code", code).put("message", message))
        }
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    /** Gets a film going again that says it plays while it stands still. */
    private fun help(p: ExoPlayer, help: StillWatch.Help) {
        if (help == StillWatch.Help.NONE) return
        if (swapCoordinator.isSwapping()) {
            oldFilmStill = true
            playerView.setKeepContentOnPlayerReset(true)
            val snap = refreshMainSnapshot()
            applySwapAction(
                swapCoordinator.onOldFilmStill(
                    SystemClock.elapsedRealtime(),
                    gaveUp = help == StillWatch.Help.GIVE_UP,
                    main = snap,
                ),
            )
            scheduleSwapMaintenance()
            return
        }
        when (help) {
            StillWatch.Help.NONE -> return
            // To exactly the same place would do nothing: ExoPlayer is there already.
            StillWatch.Help.STEP_BACK ->
                if (currentIsLive) p.seekToDefaultPosition() else p.seekTo((p.currentPosition - STEP_BACK_MS).coerceAtLeast(0L))
            StillWatch.Help.OPEN_AGAIN -> {
                isOpenedAgain = true
                p.stop()
                isOpenedAgain = false
                if (currentIsLive) p.seekToDefaultPosition()
                p.prepare()
            }
            StillWatch.Help.GIVE_UP -> {
                isOpenedAgain = true
                p.stop()
                fail("STOOD_STILL", "The film says it plays but does not move")
            }
        }
    }

    /**
     * Jumps to the saved place once the length is known, before anything of the beginning is fetched or shown.
     * A file that never tells its length just begins. Returns true only when a seek was actually started.
     */
    private fun goToStart(player: ExoPlayer, isLastChance: Boolean): Boolean {
        if (startPart <= 0.0) return false
        val target = PlayPlan.placeMs(startPart, player.duration)
        if (target == null && !isLastChance) return false
        startPart = 0.0
        if (target != null) {
            player.seekTo(target)
            emitTime(player)
            player.playWhenReady = playsAfterStart
            return true
        }
        return false
    }

    /** The page hears at once that a channel has nothing to show, instead of after a stretch of black. */
    private fun endEmptyChannel(timeline: Timeline) {
        val p = exoPlayer ?: return
        if (!currentIsLive || timeline.isEmpty || lastEmittedState == "ended") return
        val window = timeline.getWindow(p.currentMediaItemIndex, Timeline.Window())
        if (window.isPlaceholder) return
        if (!PlayPlan.isEmptyChannel(currentIsLive, goesOn = window.isDynamic || window.isLive, window.durationMs)) return
        emitState("ended")
        dispatch("ended", JSONObject())
    }

    /** A film this device plays without its picture or its sound is no film: the page takes another version. True when it was one. */
    private fun failsUnseen(tracks: Tracks): Boolean {
        val code = PlayPlan.missing(
            hasPicture = tracks.containsType(C.TRACK_TYPE_VIDEO),
            showsPicture = tracks.isTypeSelected(C.TRACK_TYPE_VIDEO),
            hasSound = tracks.containsType(C.TRACK_TYPE_AUDIO),
            playsSound = tracks.isTypeSelected(C.TRACK_TYPE_AUDIO),
            isLive = currentIsLive,
        ) ?: return false
        awaitingSwapReady = false
        isOpenedAgain = true
        exoPlayer?.stop()
        fail(code, "This device cannot decode it")
        return true
    }

    private fun emitState(state: String) {
        if (lastEmittedState == state) return
        lastEmittedState = state
        dispatch("state", JSONObject().put("state", state))
    }

    private fun buildTimePayload(player: ExoPlayer): JSONObject {
        val currentSec = (player.currentPosition.coerceAtLeast(0L)) / 1000.0
        val durMs = player.duration
        val durationSec = if (durMs == C.TIME_UNSET || durMs < 0L) 0.0 else durMs / 1000.0
        return JSONObject()
            .put("currentTime", currentSec)
            .put("duration", durationSec)
            .put("filled", player.bufferedPosition.coerceAtLeast(0L) / 1000.0)
    }

    private fun emitTime(player: ExoPlayer) {
        dispatch("time", buildTimePayload(player))
    }

    private fun emitTimeImmediate(player: ExoPlayer) {
        dispatchImmediate("time", buildTimePayload(player))
    }

    // "Exceeds capabilities" still counts as playable: such a voice nearly always plays, and refusing it would give the wrong language.
    private fun trackGroups(tracks: Tracks): List<TrackGroupInfo> =
        tracks.groups.map { group ->
            val kind = when (group.type) {
                C.TRACK_TYPE_AUDIO -> TrackKind.AUDIO
                C.TRACK_TYPE_TEXT -> TrackKind.TEXT
                else -> TrackKind.OTHER
            }
            TrackGroupInfo(kind, List(group.length) { i -> group.isTrackSupported(i, true) })
        }

    private fun emitTracks(tracks: Tracks) {
        val groups = trackGroups(tracks)
        val audioArr = JSONArray()
        val subArr = JSONArray()
        for (kind in listOf(TrackKind.AUDIO, TrackKind.TEXT)) {
            val arr = if (kind == TrackKind.AUDIO) audioArr else subArr
            val prefix = if (kind == TrackKind.AUDIO) "Audio" else "Subtitle"
            for (entry in TrackPlan.list(groups, kind)) {
                val group = tracks.groups[entry.groupIndex]
                val fmt = group.getTrackFormat(entry.trackIndex)
                val lang = fmt.language ?: ""
                val label = fmt.label ?: lang.ifEmpty { "$prefix ${entry.index + 1}" }
                arr.put(
                    JSONObject()
                        .put("id", entry.id)
                        .put("index", entry.index)
                        .put("language", lang)
                        .put("label", label)
                        .put("active", group.isTrackSelected(entry.trackIndex)),
                )
            }
        }
        dispatch("tracks", JSONObject().put("audio", audioArr).put("subtitles", subArr))
    }

    private fun isHardwareVideoDecoder(info: MediaCodecInfo): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return info.isHardwareAccelerated && !info.isSoftwareOnly
        }
        val lower = info.name.lowercase(Locale.US)
        if (lower.startsWith("omx.google.") || lower.startsWith("c2.android.") || lower.startsWith("omx.ffmpeg.")) {
            return false
        }
        if (lower.contains(".sw.") || lower.contains("software")) return false
        return true
    }

    private fun currentDisplay(): Display? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                context.display?.let { return it }
            } catch (_: UnsupportedOperationException) {
                // Non-visual context; fall back to DisplayManager.
            }
        }
        val dm = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        return dm?.getDisplay(Display.DEFAULT_DISPLAY)
    }

    private fun detectDisplayHeight(display: Display?): Int {
        val mode = display?.mode
        if (mode != null && mode.physicalWidth > 0 && mode.physicalHeight > 0) {
            return minOf(mode.physicalWidth, mode.physicalHeight)
        }
        val dm = context.resources.displayMetrics
        return minOf(dm.widthPixels, dm.heightPixels).coerceAtLeast(1)
    }

    @Suppress("DEPRECATION")
    private fun detectDisplayHdr(display: Display?): Boolean {
        if (display == null) return false
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            display.mode.supportedHdrTypes.isNotEmpty()
        } else {
            display.hdrCapabilities?.supportedHdrTypes?.isNotEmpty() == true
        }
    }

    fun dispatchKey(action: String) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            dispatch("key", JSONObject().put("action", action))
        }
    }

    fun dispatchVoice(payload: JSONObject) {
        if (released) return
        dispatch("voice", payload)
    }

    fun dispatchOnline(online: Boolean) {
        if (released) return
        dispatch("online", JSONObject().put("online", online))
    }

    /** The television's own keyboard came or went. While it is there the remote is in it and not on the page. */
    fun dispatchKeyboard(isOpen: Boolean) {
        if (released) return
        dispatch("keyboard", JSONObject().put("open", isOpen))
    }

    fun dispatchRawJson(event: String, rawJsonPayload: String) {
        if (released) return
        val jsEvent = JSONObject.quote(event)
        val script = "if(window.__couchPlayerDispatch){window.__couchPlayerDispatch($jsEvent,$rawJsonPayload);}"
        mainHandler.post {
            if (released) return@post
            evaluateJsSafe(script)
        }
    }

    private fun dispatch(event: String, payload: JSONObject) {
        if (released) return
        val script = buildDispatchScript(event, payload)
        mainHandler.post {
            if (released) return@post
            evaluateJsSafe(script)
        }
    }

    /** For the logbook: the screen went off with a film on it. Held on, it was the button of the phone and not the clock. */
    fun tellDark(isHeld: Boolean) {
        if (released || !hasActiveMedia()) return
        dispatchImmediate("dark", JSONObject().put("playback", currentPlaybackKind().name.lowercase(Locale.US)).put("held", isHeld))
    }

    private fun dispatchImmediate(event: String, payload: JSONObject) {
        if (released) return
        evaluateJsSafe(buildDispatchScript(event, payload))
    }

    private fun buildDispatchScript(event: String, payload: JSONObject): String {
        val jsEvent = JSONObject.quote(event)
        val jsPayload = payload.toString()
        return "if(window.__couchPlayerDispatch){window.__couchPlayerDispatch($jsEvent,$jsPayload);}"
    }

    private fun evaluateJsSafe(script: String) {
        if (released) return
        try {
            webView.evaluateJavascript(script, null)
        } catch (_: Exception) {
            // WebView may be mid-recovery after renderer crash.
        }
    }

    private fun guessSubtitleMime(url: String): String {
        val clean = url.substringBefore('?').lowercase(Locale.US)
        return when {
            clean.endsWith(".srt") -> MimeTypes.APPLICATION_SUBRIP
            clean.endsWith(".ass") || clean.endsWith(".ssa") -> MimeTypes.TEXT_SSA
            clean.endsWith(".ttml") || clean.endsWith(".xml") || clean.endsWith(".dfxp") -> MimeTypes.APPLICATION_TTML
            else -> MimeTypes.TEXT_VTT
        }
    }

    private fun buildMediaItem(url: String, subtitleUrl: String?): MediaItem {
        val builder = MediaItem.Builder().setUri(Uri.parse(url))
        if (!subtitleUrl.isNullOrBlank()) {
            val subConfig = MediaItem.SubtitleConfiguration.Builder(Uri.parse(subtitleUrl))
                .setMimeType(guessSubtitleMime(subtitleUrl))
                .setSelectionFlags(C.SELECTION_FLAG_DEFAULT)
                .build()
            builder.setSubtitleConfigurations(listOf(subConfig))
        }
        return builder.build()
    }

    // -------------------------------------------------------------------------
    // Shared CouchPlayer interface & diagnostics methods (invoked from WebView JS)
    // -------------------------------------------------------------------------

    @JavascriptInterface
    fun abilities(): String {
        val hwVideoMimes = HashSet<String>()
        val audioMimes = HashSet<String>()
        try {
            val codecs = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            for (info in codecs) {
                if (info.isEncoder) continue
                val isHwVideo = !hasVideoChip || isHardwareVideoDecoder(info)
                for (type in info.supportedTypes) {
                    val mime = type.lowercase(Locale.US)
                    if (mime.startsWith("video/")) {
                        if (isHwVideo) hwVideoMimes.add(mime)
                    } else if (mime.startsWith("audio/")) {
                        audioMimes.add(mime)
                    }
                }
            }
        } catch (_: Exception) {
            // Fall back to empty decoder sets if MediaCodecList throws on an unusual ROM.
        }

        // Also check HDMI/device passthrough audio encodings reported by Android itself.
        var audioCaps: AudioCapabilities? = null
        try {
            audioCaps = AudioCapabilities.getCapabilities(context, AudioAttributes.DEFAULT, null)
        } catch (_: Exception) { /* ignore */ }

        // Media3 1.5.1 opens these containers itself, and shows these subtitles inside them. Not those of a DVD ("vobsub"): 1.5.1 has no decoder for them.
        val containers = JSONArray(listOf("mkv", "mp4", "ts", "webm"))
        val insideSubtitles = JSONArray(listOf("srt", "ass", "vtt", "pgs", "dvbsub"))

        val video = JSONArray()
        if ("video/avc" in hwVideoMimes) video.put("h264")
        if ("video/hevc" in hwVideoMimes) video.put("hevc")
        if ("video/av01" in hwVideoMimes) video.put("av1")
        if ("video/x-vnd.on2.vp9" in hwVideoMimes) video.put("vp9")

        val audio = JSONArray()
        if ("audio/mp4a-latm" in audioMimes) audio.put("aac")
        if ("audio/mpeg" in audioMimes) audio.put("mp3")
        if ("audio/ac3" in audioMimes || audioCaps?.supportsEncoding(C.ENCODING_AC3) == true) audio.put("ac3")
        if ("audio/eac3" in audioMimes || "audio/eac3-joc" in audioMimes ||
            audioCaps?.supportsEncoding(C.ENCODING_E_AC3) == true ||
            audioCaps?.supportsEncoding(C.ENCODING_E_AC3_JOC) == true
        ) {
            audio.put("eac3")
        }
        if ("audio/vnd.dts" in audioMimes || "audio/vnd.dts.hd" in audioMimes || "audio/vnd.dts.uhd" in audioMimes ||
            audioCaps?.supportsEncoding(C.ENCODING_DTS) == true ||
            audioCaps?.supportsEncoding(C.ENCODING_DTS_HD) == true
        ) {
            audio.put("dts")
        }
        if ("audio/true-hd" in audioMimes || audioCaps?.supportsEncoding(C.ENCODING_DOLBY_TRUEHD) == true) {
            audio.put("truehd")
        }
        if ("audio/opus" in audioMimes) audio.put("opus")
        if ("audio/flac" in audioMimes) audio.put("flac")
        if ("audio/vorbis" in audioMimes) audio.put("vorbis")

        val display = currentDisplay()
        return JSONObject()
            .put("containers", containers)
            .put("video", video)
            .put("audio", audio)
            .put("inside_subtitles", insideSubtitles)
            .put("hdr", detectDisplayHdr(display))
            .put("height", detectDisplayHeight(display))
            .toString()
    }

    @JavascriptInterface
    fun lastCrash(): String = CrashStore.readAndClear(context)

    @JavascriptInterface
    fun about(): String {
        var versionName = "0"
        var versionCode = 0L
        try {
            val info = context.packageManager.getPackageInfo(context.packageName, 0)
            versionName = info.versionName ?: "0"
            versionCode = PackageInfoCompat.getLongVersionCode(info)
        } catch (_: Exception) { /* ignore */ }

        val waiting = try { getUpdateWaiting() } catch (_: Exception) { null }
        val allowed = try { getUpdatesAllowed() } catch (_: Exception) { false }

        return JSONObject()
            .put("platform", "android")
            .put("model", Build.MODEL ?: "")
            .put("manufacturer", Build.MANUFACTURER ?: "")
            .put("android", Build.VERSION.RELEASE ?: "")
            .put("sdk", Build.VERSION.SDK_INT)
            .put("app_version", versionName)
            .put("version_code", versionCode)
            .put("tv", isTv)
            .put("update_waiting", waiting ?: JSONObject.NULL)
            .put("updates_allowed", allowed)
            .toString()
    }

    @JavascriptInterface
    fun canSwap(): Boolean = true

    @JavascriptInterface
    open fun canKeep(): Boolean = false

    @JavascriptInterface
    fun warm(sourceJson: String?) {
        if (released) return
        val raw = sourceJson?.trim().orEmpty()
        if (raw.isEmpty() || raw == "null" || raw == "undefined") {
            mainHandler.post {
                if (released) return@post
                val snap = refreshMainSnapshot()
                applySwapAction(swapCoordinator.onWarm(SystemClock.elapsedRealtime(), null, 0L, 0L, 0L, currentUrl, snap))
                scheduleSwapMaintenance()
            }
            return
        }
        val obj = try { JSONObject(raw) } catch (_: Exception) { JSONObject() }
        val keptKey = optCleanString(obj, "kept")
        val resolvedPlayable = if (keptKey.isNotEmpty()) resolveKeptMedia(keptKey) else null
        if (released) return
        val url = if (keptKey.isNotEmpty()) {
            resolvedPlayable?.uri.orEmpty()
        } else {
            optCleanString(obj, "url").takeIf { PlayPlan.isPlayable(it) }.orEmpty()
        }
        val startMs = (optFiniteDouble(obj, "startTime").coerceAtLeast(0.0) * 1000.0).toLong()
        val rawBytes = obj.optLong("bytes", 0L).coerceAtLeast(0L)
        val fileBytes = if (rawBytes > 0L) rawBytes else (resolvedPlayable?.fileBytes ?: 0L)
        val lengthMs = (optFiniteDouble(obj, "seconds").coerceAtLeast(0.0) * 1000.0).toLong()
        mainHandler.post {
            if (released || hostStopped) return@post
            val snap = refreshMainSnapshot()
            applySwapAction(
                swapCoordinator.onWarm(
                    nowMs = SystemClock.elapsedRealtime(),
                    url = url.ifEmpty { null },
                    startMs = startMs,
                    fileBytes = fileBytes,
                    fileDurationMs = lengthMs,
                    currentPlayingUrl = currentUrl,
                    main = snap,
                ),
            )
            scheduleSwapMaintenance()
        }
    }

    @JavascriptInterface
    fun swap(sourceJson: String?) {
        if (released) return
        val raw = sourceJson?.trim().orEmpty()
        val obj = try { JSONObject(raw) } catch (_: Exception) { JSONObject() }
        val keptKey = optCleanString(obj, "kept")
        val resolvedPlayable = if (keptKey.isNotEmpty()) resolveKeptMedia(keptKey) else null
        if (released) return
        val rawSubUrl = optCleanString(obj, "subtitleUrl").ifEmpty { null }
        val subUrl = resolveSubtitleUrl(rawSubUrl)
        val isLive = obj.optBoolean("isLive", false)
        val isTrailer = obj.optBoolean("trailer", false)

        mainHandler.post {
            if (released) return@post
            if (hostStopped) {
                applySwapAction(swapCoordinator.onSwapRejected(SwapPlan.CODE_LEFT_APP, "Left the app while switching"), immediate = true)
                scheduleSwapMaintenance()
                return@post
            }
            if (keptKey.isNotEmpty() && resolvedPlayable == null) {
                if (SwapPlan.shouldUseLoadInsteadOfSwap(currentIsLive, currentIsTrailer, isLive, isTrailer)) {
                    cancelSwapAndWarm()
                    emitState("error")
                    dispatch("error", JSONObject().put("code", "KEPT_GONE").put("message", "Kept file is missing"))
                } else {
                    applySwapAction(swapCoordinator.onSwapRejected("KEPT_GONE", "Kept file is missing"))
                    scheduleSwapMaintenance()
                }
                return@post
            }
            val url = if (keptKey.isNotEmpty()) {
                resolvedPlayable!!.uri
            } else {
                optCleanString(obj, "url").takeIf { PlayPlan.isPlayable(it) }.orEmpty()
            }
            if (url.isEmpty()) {
                if (SwapPlan.shouldUseLoadInsteadOfSwap(currentIsLive, currentIsTrailer, isLive, isTrailer)) {
                    loadResolved(obj, url, resolvedPlayable?.key, subUrl, resolvedPlayable)
                } else {
                    applySwapAction(swapCoordinator.onSwapRejected("NO_MEDIA_URL", "Missing media URL"))
                    scheduleSwapMaintenance()
                }
                return@post
            }
            if (SwapPlan.shouldUseLoadInsteadOfSwap(currentIsLive, currentIsTrailer, isLive, isTrailer)) {
                loadResolved(obj, url, resolvedPlayable?.key, subUrl, resolvedPlayable)
                return@post
            }

            val startSec = optFiniteDouble(obj, "startTime").coerceAtLeast(0.0)
            val part = optFiniteDouble(obj, "startPart")
            val resolvedPart = if (PlayPlan.isPart(part)) part else 0.0
            val autoplay = obj.optBoolean("autoplay", true)
            val rawBytes = obj.optLong("bytes", 0L).coerceAtLeast(0L)
            val fileBytes = if (rawBytes > 0L) rawBytes else (resolvedPlayable?.fileBytes ?: 0L)
            val lengthMs = (optFiniteDouble(obj, "seconds").coerceAtLeast(0.0) * 1000.0).toLong()
            val fallbackStartMs = (startSec * 1000.0).toLong()

            pendingSwapSpec = PendingSwapSpec(
                url = url,
                keptKey = resolvedPlayable?.key,
                subtitleUrl = subUrl,
                words = wordsIn(obj) ?: resolvedPlayable?.words,
                startPart = resolvedPart,
                startMs = fallbackStartMs,
                autoplay = autoplay,
                fileBytes = fileBytes,
                lengthMs = lengthMs,
            )
            val snap = refreshMainSnapshot()
            val action = swapCoordinator.onSwap(
                nowMs = SystemClock.elapsedRealtime(),
                url = url,
                fallbackStartMs = fallbackStartMs,
                hasStartPart = resolvedPart > 0.0,
                autoplay = autoplay,
                fileBytes = fileBytes,
                fileDurationMs = lengthMs,
                main = snap,
            )
            swapCoordinator.activeSlotId()?.let { id -> livePreloads[id]?.phase = swapCoordinator.phase }
            applySwapAction(action)
            scheduleSwapMaintenance()
        }
    }

    @JavascriptInterface
    fun load(sourceJson: String?) {
        if (released) return
        val obj = try { JSONObject(sourceJson.orEmpty()) } catch (_: Exception) { JSONObject() }
        val keptKey = optCleanString(obj, "kept")
        val resolvedPlayable = if (keptKey.isNotEmpty()) resolveKeptMedia(keptKey) else null
        if (released) return
        val rawSubUrl = optCleanString(obj, "subtitleUrl").ifEmpty { null }
        val subUrl = resolveSubtitleUrl(rawSubUrl)

        mainHandler.post {
            if (released) return@post
            if (keptKey.isNotEmpty() && resolvedPlayable == null) {
                cancelSwapAndWarm()
                emitState("error")
                dispatch("error", JSONObject().put("code", "KEPT_GONE").put("message", "Kept file is missing"))
                return@post
            }
            val url = if (keptKey.isNotEmpty()) {
                resolvedPlayable!!.uri
            } else {
                optCleanString(obj, "url").takeIf { PlayPlan.isPlayable(it) }.orEmpty()
            }
            loadResolved(obj, url, resolvedPlayable?.key, subUrl, resolvedPlayable)
        }
    }

    private fun loadResolved(
        obj: JSONObject,
        url: String,
        keptKey: String?,
        subUrl: String?,
        playable: KeptPlayable?,
    ) {
        if (url.isEmpty()) {
            cancelSwapAndWarm()
            emitState("error")
            dispatch("error", JSONObject().put("code", "NO_MEDIA_URL").put("message", "Missing media URL"))
            return
        }
        val startSec = optFiniteDouble(obj, "startTime").coerceAtLeast(0.0)
        val part = optFiniteDouble(obj, "startPart")
        val resolvedPart = if (PlayPlan.isPart(part)) part else 0.0
        val autoplay = obj.optBoolean("autoplay", true)
        val rawBytes = obj.optLong("bytes", 0L).coerceAtLeast(0L)
        val fileBytes = if (rawBytes > 0L) rawBytes else (playable?.fileBytes ?: 0L)
        val lengthMs = (optFiniteDouble(obj, "seconds").coerceAtLeast(0.0) * 1000.0).toLong()
        val isLive = obj.optBoolean("isLive", false)
        val isTrailer = obj.optBoolean("trailer", false)
        val startMs = if (resolvedPart > 0.0) 0L else (startSec * 1000.0).toLong()

        if (hostStopped && isTv) {
            // The television was left while this film was on its way: the page goes back, as it does when one was on.
            cancelSwapAndWarm()
            emitState("idle")
            dispatch("key", JSONObject().put("action", "stop"))
            return
        }

        pendingSwapSpec = null
        val reuse = swapCoordinator.onLoad(url = url, startMs = startMs, hasStartPart = resolvedPart > 0.0)
        scheduleSwapMaintenance()

        val reusedLive: LivePreload? = when (reuse) {
            is LoadReuseDecision.Fresh -> null
            is LoadReuseDecision.ReleaseAndFresh -> {
                releasePreloadSlot(reuse.releaseSlotId)
                null
            }
            is LoadReuseDecision.Reuse -> {
                val candidate = livePreloads.remove(reuse.slotId)
                if (candidate != null && exoPlayer != null && !candidate.released) {
                    candidate.usedByPlayer = true
                    candidate
                } else {
                    candidate?.let {
                        it.released = true
                        if (!it.usedByPlayer) it.source.releasePreloadMediaSource()
                    }
                    null
                }
            }
        }
        releaseAllPendingPreloads()

        filmGeneration++
        stillWatch.startOver()
        currentWords = wordsIn(obj) ?: playable?.words
        currentUrl = url
        currentKeptKey = keptKey
        currentSubtitleUrl = subUrl
        currentIsLive = isLive
        currentIsTrailer = isTrailer
        hasReachedReady = false
        isHibernated = false
        hibernatedPositionMs = C.TIME_UNSET
        wakingPaused = false
        isOpenedAgain = false
        oldFilmBroken = false
        oldFilmStill = false
        awaitingSwapReady = false
        emittedTracksSinceTakeover = false
        lastKnownPositionMs = startMs
        videoWidth = 0
        videoHeight = 0
        videoPixelRatio = 1f
        subtitleOffsetMs = 0L

        // When reusing a warm PreloadMediaSource, keep the existing ExoPlayer so its playbackLooper and allocator match.
        val wantedBehindMs = PlayPlan.behindMs(bufferBytes, fileBytes, lengthMs)
        filmBehindMs = wantedBehindMs
        val effectiveAutoplay = autoplay && !hostStopped
        val player = if (reusedLive != null) {
            exoPlayer!!
        } else {
            ensurePlayer(wantedBehindMs)
        }
        mainHandler.removeCallbacks(timeTicker)
        playerView.setKeepContentOnPlayerReset(false)
        onVideoVisible(true)
        emitState("loading")

        startPart = resolvedPart
        playsAfterStart = effectiveAutoplay
        resetTrackOverrides(player)

        val prevActivePreloaded = activePreloadedSource
        if (reusedLive != null && reuse is LoadReuseDecision.Reuse) {
            activePreloadedSource = reusedLive.source
            val source = buildHandoverSource(reusedLive, reuse.startMs, reuse.tracksSelected, subUrl, wantedBehindMs)
            player.setMediaSource(source, reuse.startMs)
        } else {
            activePreloadedSource = null
            player.setMediaItem(buildMediaItem(url, subUrl), startMs)
        }
        player.playWhenReady = effectiveAutoplay && startPart == 0.0
        if (hostStopped) {
            // The app was left while this film was on its way: nothing is loaded until somebody is back.
            hibernatedPositionMs = if (isLive) C.TIME_UNSET else startMs
            isHibernated = true
            emitState("paused")
        } else {
            player.prepare()
        }
        releasePreviousActivePreloaded(prevActivePreloaded)
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    private fun optCleanString(obj: JSONObject, key: String): String =
        if (obj.isNull(key)) "" else obj.optString(key, "").trim()

    private fun resolveSubtitleUrl(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        resolveKeptSubtitleUrl(trimmed)?.let { return it }
        return if (PlayPlan.isPlayable(trimmed)) trimmed else null
    }

    private fun optFiniteDouble(obj: JSONObject, key: String): Double {
        val v = obj.optDouble(key, 0.0)
        return if (v.isFinite()) v else 0.0
    }

    private fun resetTrackOverrides(player: ExoPlayer) {
        player.trackSelectionParameters = player.trackSelectionParameters
            .buildUpon()
            .clearOverrides()
            .setTrackTypeDisabled(C.TRACK_TYPE_AUDIO, false)
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, false)
            .build()
    }

    private fun refreshMainSnapshot(): MainFilmState {
        val p = exoPlayer
        if (currentUrl == null || p == null || startPart > 0.0) {
            val none = MainFilmState.NONE
            mainFilmSnapshot = none
            return none
        }
        val rawPos = p.currentPosition.coerceAtLeast(0L)
        if (hasReachedReady && rawPos > 0L) {
            lastKnownPositionMs = rawPos
        }
        val posMs = when {
            isHibernated && hibernatedPositionMs > 0L -> hibernatedPositionMs
            rawPos > 0L -> rawPos
            else -> lastKnownPositionMs
        }
        val durRaw = p.duration
        val durMs = if (durRaw == C.TIME_UNSET || durRaw < 0L) 0L else durRaw
        val bufPos = p.bufferedPosition.coerceAtLeast(0L)
        val aheadMs = (bufPos - posMs).coerceAtLeast(0L)
        val st = p.playbackState
        val ended = lastEmittedState == "ended" || st == Player.STATE_ENDED
        val brokenOrEnded = oldFilmBroken ||
            lastEmittedState == "error" ||
            ended ||
            st == Player.STATE_IDLE
        val isPaused = isHibernated || ended || !p.playWhenReady
        val isStillOrBroken = brokenOrEnded || oldFilmStill
        val isBuffering = !isPaused && !isStillOrBroken && st == Player.STATE_BUFFERING
        val isPlaying = !isPaused && !isStillOrBroken && st == Player.STATE_READY && p.isPlaying
        val snap = MainFilmState(
            hasFilm = true,
            isPlaying = isPlaying,
            isBuffering = isBuffering,
            isPaused = isPaused,
            isStillOrBroken = isStillOrBroken,
            positionMs = posMs,
            bufferedAheadMs = aheadMs,
            durationMs = durMs,
            isEnded = ended,
        )
        mainFilmSnapshot = snap
        return snap
    }

    private fun scheduleSwapMaintenance() {
        mainHandler.removeCallbacks(swapTicker)
        mainHandler.removeCallbacks(warmIdleExpiry)
        mainHandler.removeCallbacks(swapTimeoutRunnable)
        if (released) return
        val now = SystemClock.elapsedRealtime()
        when (swapCoordinator.phase) {
            SwapPhase.IDLE -> return
            SwapPhase.WARM -> {
                swapCoordinator.warmIdleRemainingMs(now)?.let { rem ->
                    mainHandler.postDelayed(warmIdleExpiry, rem.coerceAtLeast(1L))
                }
                mainHandler.postDelayed(swapTicker, WARM_TICK_MS)
            }
            SwapPhase.SWAP -> {
                swapCoordinator.swapTimeoutRemainingMs(now)?.let { rem ->
                    mainHandler.postDelayed(swapTimeoutRunnable, rem.coerceAtLeast(1L))
                }
                mainHandler.postDelayed(swapTicker, SWAP_TICK_MS)
            }
        }
    }

    private fun ensurePreloadTrackSelector(): DefaultTrackSelector {
        preloadTrackSelector?.let { return it }
        val selector = DefaultTrackSelector(context)
        selector.init({}, DefaultBandwidthMeter.getSingletonInstance(context))
        preloadTrackSelector = selector
        return selector
    }

    private fun createPreloadMediaSource(
        url: String,
        preloadControl: PreloadMediaSource.PreloadControl,
        player: ExoPlayer,
        countingAllocator: CountingAllocator,
        checkEveryBytes: Int,
    ): Pair<PreloadMediaSource, InspectableMediaSource> {
        val uri = Uri.parse(url)
        val contentType = Util.inferContentTypeForUriAndMimeType(uri, null)
        val childFactory: MediaSource.Factory = if (contentType == C.CONTENT_TYPE_OTHER) {
            ProgressiveMediaSource.Factory(DefaultDataSource.Factory(context))
                .setContinueLoadingCheckIntervalBytes(checkEveryBytes)
        } else {
            DefaultMediaSourceFactory(context)
        }
        val inspectable = InspectableMediaSource(childFactory.createMediaSource(buildMediaItem(url, null)))
        val caps = Array(player.rendererCount) { idx -> player.getRenderer(idx).capabilities }
        val factory = PreloadMediaSource.Factory(
            childFactory,
            preloadControl,
            ensurePreloadTrackSelector(),
            DefaultBandwidthMeter.getSingletonInstance(context),
            caps,
            countingAllocator,
            player.playbackLooper,
        )
        return factory.createMediaSource(inspectable) to inspectable
    }

    private fun applySwapAction(action: SwapAction, immediate: Boolean = false) {
        swapLog {
            val name = action.javaClass.simpleName
            val detail = when (action) {
                is SwapAction.StartPreload -> "from ${action.target.startMs} now=${action.startLoadingNow}"
                is SwapAction.TakeOver -> "at ${action.positionMs}, loaded from ${action.preloadedStartMs}"
                is SwapAction.SwapFailed -> action.code
                else -> ""
            }
            if (action is SwapAction.None) null else "$name $detail; film at ${mainFilmSnapshot.positionMs}, ${mainFilmSnapshot.bufferedAheadMs} ahead"
        }
        when (action) {
            SwapAction.None -> return
            is SwapAction.ReleaseSlot -> {
                releasePreloadSlot(action.slotId)
                if (!swapCoordinator.isSwapping()) pendingSwapSpec = null
            }
            is SwapAction.StartPreload -> {
                action.releaseSlotId?.let { releasePreloadSlot(it) }
                startPreloadSlot(action.target, action.startLoadingNow)
            }
            is SwapAction.ResumePreload -> {
                val live = livePreloads[action.slotId] ?: return
                if (!live.released && !live.usedByPlayer) {
                    live.phase = swapCoordinator.phase
                    live.source.preload(action.startMs * 1000L)
                }
            }
            is SwapAction.TakeOver -> performTakeOver(action)
            is SwapAction.SwapFailed -> {
                action.releaseSlotId?.let { releasePreloadSlot(it) }
                pendingSwapSpec = null
                val payload = JSONObject().put("code", action.code).put("message", action.message)
                if (immediate) dispatchImmediate("swapfailed", payload) else dispatch("swapfailed", payload)
                if (action.deferredOldErrorCode != null) {
                    if (SwapPlan.shouldStopPlayerOnDeferredError(action.deferredOldErrorCode)) {
                        isOpenedAgain = true
                        exoPlayer?.stop()
                    }
                    fail(action.deferredOldErrorCode, action.deferredOldErrorMessage ?: "Playback error", immediate = immediate)
                }
            }
        }
    }

    private fun startPreloadSlot(target: PreloadTarget, startLoadingNow: Boolean) {
        if (released) return
        val player = exoPlayer ?: ensurePlayer(PlayPlan.behindMs(bufferBytes, target.fileBytes, target.fileDurationMs))
        val baseAllocator = playerLoadControl?.allocator ?: return
        val countingAllocator = CountingAllocator(baseAllocator)
        var liveRef: LivePreload? = null
        var inspectableRef: InspectableMediaSource? = null
        val control = object : PreloadMediaSource.PreloadControl {
            override fun onSourcePrepared(mediaSource: PreloadMediaSource): Boolean {
                if (released) return false
                val live = liveRef ?: return false
                if (live.released || live.usedByPlayer) return false
                if (live.phase == SwapPhase.WARM && !SwapPlan.canWarmLoadNow(mainFilmSnapshot)) {
                    postPreloadProgress(
                        slotId = live.slotId,
                        tracksSelected = false,
                        bufferedEndMs = live.startMs,
                        loadedToEnd = false,
                        pausedForPriority = true,
                        pausedAtLimit = false,
                    )
                    return false
                }
                return true
            }

            override fun onTracksSelected(mediaSource: PreloadMediaSource): Boolean {
                if (released) return false
                val live = liveRef ?: return false
                if (live.released || live.usedByPlayer) return false
                val keysMs = inspectableRef?.currentPeriod?.let { cleanStartsMs(it, live.startMs * 1000L) }.orEmpty()
                swapLog { "clean starts ${keysMs.take(12)}" }
                mainHandler.post { if (!released) swapCoordinator.onKeys(live.slotId, keysMs) }
                val bufUs = inspectableRef?.currentPeriod?.bufferedPositionUs
                if (bufUs == C.TIME_END_OF_SOURCE) {
                    postPreloadProgress(
                        slotId = live.slotId,
                        tracksSelected = true,
                        bufferedEndMs = Long.MAX_VALUE / 4,
                        loadedToEnd = true,
                        pausedForPriority = false,
                        pausedAtLimit = false,
                    )
                    return false
                }
                val bufferedEndMs = if (bufUs != null && bufUs > 0L) bufUs / 1000L else live.startMs
                val bufferedDurationMs = bufferedEndMs - live.startMs
                val decision = SwapPlan.decideContinueLoading(
                    phase = live.phase,
                    preloadStartMs = live.startMs,
                    bufferedDurationMs = bufferedDurationMs,
                    allocatedBytes = live.allocator.ownBytesAllocated(),
                    fileBytes = live.fileBytes,
                    fileDurationMs = live.fileDurationMs,
                    maxWarmBytes = swapCoordinator.maxWarmBytes,
                    bufferBytes = bufferBytes,
                    main = mainFilmSnapshot,
                )
                if (decision == SwapPlan.ContinueDecision.TOO_HEAVY) {
                    postPreloadTooHeavy(live)
                    return false
                }
                postPreloadProgress(
                    slotId = live.slotId,
                    tracksSelected = true,
                    bufferedEndMs = bufferedEndMs,
                    loadedToEnd = false,
                    pausedForPriority = decision == SwapPlan.ContinueDecision.PAUSE_FOR_PRIORITY,
                    pausedAtLimit = decision == SwapPlan.ContinueDecision.STOP_AT_LIMIT,
                )
                return decision == SwapPlan.ContinueDecision.CONTINUE
            }

            override fun onContinueLoadingRequested(
                mediaSource: PreloadMediaSource,
                bufferedDurationUs: Long,
            ): Boolean {
                if (released) return false
                val live = liveRef ?: return false
                if (live.released || live.usedByPlayer) return false
                val bufferedDurationMs = bufferedDurationUs / 1000L
                val bufferedEndMs = (live.startMs + bufferedDurationMs).coerceAtLeast(0L)
                val decision = SwapPlan.decideContinueLoading(
                    phase = live.phase,
                    preloadStartMs = live.startMs,
                    bufferedDurationMs = bufferedDurationMs,
                    allocatedBytes = live.allocator.ownBytesAllocated(),
                    fileBytes = live.fileBytes,
                    fileDurationMs = live.fileDurationMs,
                    maxWarmBytes = swapCoordinator.maxWarmBytes,
                    bufferBytes = bufferBytes,
                    main = mainFilmSnapshot,
                )
                if (decision == SwapPlan.ContinueDecision.TOO_HEAVY) {
                    postPreloadTooHeavy(live)
                    return false
                }
                postPreloadProgress(
                    slotId = live.slotId,
                    tracksSelected = true,
                    bufferedEndMs = bufferedEndMs,
                    loadedToEnd = false,
                    pausedForPriority = decision == SwapPlan.ContinueDecision.PAUSE_FOR_PRIORITY,
                    pausedAtLimit = decision == SwapPlan.ContinueDecision.STOP_AT_LIMIT,
                )
                return decision == SwapPlan.ContinueDecision.CONTINUE
            }

            override fun onUsedByPlayer(mediaSource: PreloadMediaSource) {
                liveRef?.usedByPlayer = true
            }

            override fun onLoadedToTheEndOfSource(mediaSource: PreloadMediaSource) {
                if (released) return
                val live = liveRef ?: return
                if (live.released || live.usedByPlayer) return
                postPreloadProgress(
                    slotId = live.slotId,
                    tracksSelected = true,
                    bufferedEndMs = Long.MAX_VALUE / 4,
                    loadedToEnd = true,
                    pausedForPriority = false,
                    pausedAtLimit = false,
                )
            }

            override fun onPreloadError(error: PreloadException, mediaSource: PreloadMediaSource) {
                if (released) return
                val live = liveRef ?: return
                if (live.released || live.usedByPlayer) return
                val code = preloadErrorCode(error)
                val message = PlayPlan.whyOf(error)
                mainHandler.post {
                    if (released || live.released || live.usedByPlayer) return@post
                    refreshMainSnapshot()
                    applySwapAction(swapCoordinator.onPreloadError(live.slotId, code, message))
                    scheduleSwapMaintenance()
                }
            }
        }
        val (preloadSource, inspectable) = createPreloadMediaSource(
            url = target.url,
            preloadControl = control,
            player = player,
            countingAllocator = countingAllocator,
            checkEveryBytes = SwapPlan.checkEveryBytes(target.fileBytes, target.fileDurationMs),
        )
        inspectableRef = inspectable
        val live = LivePreload(
            slotId = target.slotId,
            url = target.url,
            startMs = target.startMs,
            fileBytes = target.fileBytes,
            fileDurationMs = target.fileDurationMs,
            allocator = countingAllocator,
            source = preloadSource,
            phase = swapCoordinator.phase,
        )
        liveRef = live
        livePreloads[target.slotId] = live
        if (startLoadingNow) {
            preloadSource.preload(target.startMs * 1000L)
        }
    }

    /**
     * The pictures from the one before [fromUs] on that can be shown without earlier ones, as the index of the file
     * names them. Empty for a file without an index. Runs on the playback looper.
     */
    private fun cleanStartsMs(period: MediaPeriod, fromUs: Long): List<Long> {
        val found = ArrayList<Long>()
        var atUs = period.getAdjustedSeekPositionUs(fromUs, SeekParameters.PREVIOUS_SYNC)
        if (atUs > fromUs || (atUs == 0L && fromUs > KEYS_AHEAD_US)) return found
        while (found.size < KEYS_MAX && atUs <= fromUs + KEYS_AHEAD_US) {
            // Rounded up: a hair too early would mean the picture before it, and everything in between.
            found.add((atUs + 999L) / 1000L)
            val next = period.getAdjustedSeekPositionUs(atUs + 1L, SeekParameters.NEXT_SYNC)
            if (next <= atUs + 1L) break
            atUs = next
        }
        return found
    }

    private fun postPreloadTooHeavy(live: LivePreload) {
        if (released) return
        mainHandler.post {
            if (released || live.released || live.usedByPlayer) return@post
            refreshMainSnapshot()
            applySwapAction(
                swapCoordinator.onPreloadError(
                    live.slotId,
                    SwapPlan.CODE_TOO_HEAVY,
                    "New version needs too much memory to switch smoothly",
                ),
            )
            scheduleSwapMaintenance()
        }
    }

    private fun postPreloadProgress(
        slotId: Long,
        tracksSelected: Boolean,
        bufferedEndMs: Long,
        loadedToEnd: Boolean,
        pausedForPriority: Boolean,
        pausedAtLimit: Boolean,
    ) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            val live = livePreloads[slotId] ?: return@post
            if (live.released || live.usedByPlayer) return@post
            val snap = refreshMainSnapshot()
            applySwapAction(
                swapCoordinator.onPreloadProgress(
                    nowMs = SystemClock.elapsedRealtime(),
                    slotId = slotId,
                    tracksSelected = tracksSelected,
                    bufferedEndMs = bufferedEndMs,
                    loadedToEnd = loadedToEnd,
                    pausedForPriority = pausedForPriority,
                    pausedAtLimit = pausedAtLimit,
                    main = snap,
                ),
            )
            scheduleSwapMaintenance()
        }
    }

    private fun buildHandoverSource(
        live: LivePreload,
        takeoverPosMs: Long,
        tracksSelected: Boolean,
        subtitleUrl: String?,
        wantedBehindMs: Int,
    ): MediaSource {
        var videoSource: MediaSource = if (tracksSelected && takeoverPosMs > live.startMs) {
            PreloadedSourceAdapter(live.source, live.startMs * 1000L)
        } else {
            live.source
        }
        if (wantedBehindMs < behindMs) {
            videoSource = ShorterBackBufferSource(videoSource, builtBehindMs = behindMs, wantedBehindMs = wantedBehindMs)
        }
        return if (!subtitleUrl.isNullOrBlank()) {
            MergingMediaSource(videoSource, buildSubtitleMediaSource(context, subtitleUrl, guessSubtitleMime(subtitleUrl)))
        } else {
            videoSource
        }
    }

    private fun performTakeOver(action: SwapAction.TakeOver) {
        val spec = pendingSwapSpec
        pendingSwapSpec = null
        val live = livePreloads.remove(action.slotId)
        val player = exoPlayer
        if (spec == null || live == null || player == null || live.released) {
            live?.let {
                it.released = true
                if (!it.usedByPlayer) it.source.releasePreloadMediaSource()
            }
            dispatch("swapfailed", JSONObject().put("code", "SWAP_LOST").put("message", "Preloaded stream was lost"))
            return
        }
        live.usedByPlayer = true
        releaseAllPendingPreloads()

        mainHandler.removeCallbacks(timeTicker)
        mainHandler.removeCallbacks(swapTicker)
        mainHandler.removeCallbacks(warmIdleExpiry)
        mainHandler.removeCallbacks(swapTimeoutRunnable)

        // Replace everything that belongs to one film strictly at the moment of taking over.
        filmGeneration++
        stillWatch.startOver()
        currentUrl = spec.url
        currentKeptKey = spec.keptKey
        currentSubtitleUrl = spec.subtitleUrl
        currentIsLive = false
        currentIsTrailer = false
        currentWords = spec.words ?: currentWords
        subtitleOffsetMs = 0L
        startPart = if (action.useFallbackStartPart) spec.startPart else 0.0
        playsAfterStart = action.playWhenReady
        hasReachedReady = false
        isHibernated = false
        hibernatedPositionMs = C.TIME_UNSET
        wakingPaused = false
        isOpenedAgain = false
        livePausedAtMs = 0L
        oldFilmBroken = false
        oldFilmStill = false
        lastKnownPositionMs = action.positionMs
        playerView.subtitleView?.setCues(null)
        playerView.subtitleView?.visibility = View.GONE
        onVideoVisible(true)
        playerView.setKeepContentOnPlayerReset(true)

        // Clear lastEmittedState so the new film always emits its state after `swapped`.
        lastEmittedState = ""
        isTakingOver = true
        awaitingSwapReady = true
        emittedTracksSinceTakeover = false

        // First event of the new film is always `swapped`, followed by one empty `cue` to clear old words.
        dispatch("swapped", JSONObject().put("currentTime", action.positionMs / 1000.0))
        dispatch("cue", JSONObject().put("text", "").put("duration", 0))

        val prevActivePreloaded = activePreloadedSource
        activePreloadedSource = live.source
        resetTrackOverrides(player)
        val wantedBehindMs = PlayPlan.behindMs(bufferBytes, spec.fileBytes, spec.lengthMs)
        filmBehindMs = wantedBehindMs
        val handoverSource = buildHandoverSource(live, action.positionMs, action.tracksSelected, spec.subtitleUrl, wantedBehindMs)
        player.setMediaSource(handoverSource, if (startPart > 0.0) 0L else action.positionMs)
        player.playWhenReady = action.playWhenReady && startPart == 0.0
        player.prepare()
        isTakingOver = false

        releasePreviousActivePreloaded(prevActivePreloaded)
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    private fun preloadErrorCode(error: PreloadException): String {
        val cause = error.cause
        return when (cause) {
            is HttpDataSource.InvalidResponseCodeException -> "HTTP_${cause.responseCode}"
            is HttpDataSource.HttpDataSourceException -> "IO_NETWORK"
            is ParserException -> "PARSING_ERROR"
            is IOException -> "IO_ERROR"
            else -> "PRELOAD_ERROR"
        }
    }

    private fun releasePreloadSlot(slotId: Long) {
        val live = livePreloads.remove(slotId) ?: return
        live.released = true
        live.phase = SwapPhase.IDLE
        if (!live.usedByPlayer) {
            live.source.releasePreloadMediaSource()
        }
    }

    private fun releaseAllPendingPreloads() {
        if (livePreloads.isEmpty()) return
        val copy = livePreloads.values.toList()
        livePreloads.clear()
        for (live in copy) {
            live.released = true
            live.phase = SwapPhase.IDLE
            if (!live.usedByPlayer) {
                live.source.releasePreloadMediaSource()
            }
        }
    }

    private fun releasePreviousActivePreloaded(prev: PreloadMediaSource?) {
        prev?.releasePreloadMediaSource()
    }

    fun cancelSwapAndWarm() {
        if (released) return
        pendingSwapSpec = null
        applySwapAction(swapCoordinator.onCancel())
        releaseAllPendingPreloads()
        scheduleSwapMaintenance()
    }

    private fun dropWarmInternal() {
        if (released) return
        applySwapAction(swapCoordinator.onDropWarm())
        scheduleSwapMaintenance()
    }

    private fun stopSwapForHostLeave() {
        if (released) return
        hostStopped = true
        if (startPart > 0.0) playsAfterStart = false
        applySwapAction(swapCoordinator.onHostStopped(), immediate = true)
        releaseAllPendingPreloads()
        scheduleSwapMaintenance()
    }

    fun onHostStarted() {
        if (released) return
        hostStopped = false
    }

    fun onHostBackground() {
        if (released) return
        if (Looper.myLooper() == Looper.getMainLooper()) {
            dropWarmInternal()
        } else {
            mainHandler.post { if (!released) dropWarmInternal() }
        }
    }

    /** Called when the app is really left: ends any running switch at once with LEFT_APP before WebView pauses. */
    fun onHostStopped() {
        if (released) return
        if (Looper.myLooper() == Looper.getMainLooper()) {
            stopSwapForHostLeave()
        } else {
            mainHandler.post { if (!released) stopSwapForHostLeave() }
        }
    }

    fun onTrimMemory() {
        if (released) return
        val task = Runnable {
            if (released) return@Runnable
            dropWarmInternal()
            playerLoadControl?.allocator?.trim()
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            task.run()
        } else {
            mainHandler.post(task)
        }
    }

    /** Other words for what plays already: a channel that goes on with its next programme. */
    @JavascriptInterface
    fun describe(wordsJson: String) {
        if (released) return
        mainHandler.post {
            if (released || currentUrl == null) return@post
            val words = try { wordsIn(JSONObject(wordsJson)) } catch (_: Exception) { null }
            currentWords = words ?: return@post
            onPlaybackMetaChanged()
        }
    }

    private fun wordsIn(obj: JSONObject): FilmWords? {
        val name = obj.optString("title", "").trim()
        if (name.isEmpty()) return null
        return FilmWords(name, obj.optString("line", "").trim(), obj.optString("picture", "").trim())
    }

    @JavascriptInterface
    fun play() {
        if (released) return
        mainHandler.post {
            if (released || hostStopped) return@post
            if (startPart > 0.0) {
                playsAfterStart = true
                return@post
            }
            val p = exoPlayer ?: return@post
            if (isHibernated) {
                isHibernated = false
                wakingPaused = false
                p.volume = if (isMuted) 0f else lastVolume
                seekToKeptPlace(p)
                p.playWhenReady = true
                p.prepare()
                onPlaybackMetaChanged()
            } else {
                wakingPaused = false
                catchUpWithLive(p)
                p.play()
            }
        }
    }

    @JavascriptInterface
    fun pause() {
        if (released) return
        mainHandler.post {
            if (released) return@post
            if (startPart > 0.0) playsAfterStart = false else exoPlayer?.pause()
        }
    }

    @JavascriptInterface
    fun seek(seconds: Double) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            val p = exoPlayer ?: return@post
            val targetMs = (seconds.coerceAtLeast(0.0) * 1000.0).toLong()
            if (isHibernated) {
                hibernatedPositionMs = targetMs
                isHibernated = false
                wakingPaused = true
                p.volume = if (isMuted) 0f else lastVolume
                p.playWhenReady = false
                p.seekTo(targetMs)
                p.prepare()
                emitTime(p)
                onPlaybackMetaChanged()
                return@post
            }
            p.seekTo(targetMs)
            lastKnownPositionMs = targetMs
            if (startPart > 0.0) {
                startPart = 0.0
                p.playWhenReady = playsAfterStart
            }
            emitTime(p)
            val snap = refreshMainSnapshot()
            if (swapCoordinator.phase != SwapPhase.IDLE) {
                applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
                scheduleSwapMaintenance()
            }
        }
    }

    @JavascriptInterface
    fun stop() {
        if (released) return
        mainHandler.post {
            if (released) return@post
            stopInternal()
        }
    }

    fun stopInternal() {
        if (released) return
        cancelSwapAndWarm()
        filmGeneration++
        startPart = 0.0
        hasReachedReady = false
        isHibernated = false
        hibernatedPositionMs = C.TIME_UNSET
        wakingPaused = false
        isOpenedAgain = false
        oldFilmBroken = false
        oldFilmStill = false
        awaitingSwapReady = false
        emittedTracksSinceTakeover = false
        lastKnownPositionMs = 0L
        currentIsLive = false
        currentIsTrailer = false
        videoWidth = 0
        videoHeight = 0
        videoPixelRatio = 1f
        mainHandler.removeCallbacks(timeTicker)
        playerView.setKeepContentOnPlayerReset(false)
        val prevActivePreloaded = activePreloadedSource
        activePreloadedSource = null
        exoPlayer?.let { p ->
            p.stop()
            p.clearMediaItems()
        }
        releasePreviousActivePreloaded(prevActivePreloaded)
        currentUrl = null
        currentKeptKey = null
        currentWords = null
        currentSubtitleUrl = null
        playerView.subtitleView?.visibility = View.GONE
        onVideoVisible(false)
        dispatch("cue", JSONObject().put("text", "").put("duration", 0))
        emitState("idle")
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    @JavascriptInterface
    fun setAudioTrack(idOrIndex: String) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            selectTrack(C.TRACK_TYPE_AUDIO, idOrIndex)
        }
    }

    @JavascriptInterface
    fun setSubtitleTrack(idOrIndex: String) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            val p = exoPlayer ?: return@post
            if (idOrIndex.isBlank()) {
                p.trackSelectionParameters = p.trackSelectionParameters
                    .buildUpon()
                    .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
                    .build()
                playerView.subtitleView?.setCues(null)
                playerView.subtitleView?.visibility = View.GONE
                dispatch("cue", JSONObject().put("text", "").put("duration", 0))
                emitTracks(p.currentTracks)
            } else {
                selectTrack(C.TRACK_TYPE_TEXT, idOrIndex)
            }
        }
    }

    private fun selectTrack(trackType: Int, idOrIndex: String) {
        val p = exoPlayer ?: return
        val kind = when (trackType) {
            C.TRACK_TYPE_AUDIO -> TrackKind.AUDIO
            C.TRACK_TYPE_TEXT -> TrackKind.TEXT
            else -> return
        }
        val tracks = p.currentTracks
        val chosen = TrackPlan.choose(trackGroups(tracks), kind, idOrIndex) ?: return
        val group = tracks.groups[chosen.groupIndex]
        p.trackSelectionParameters = p.trackSelectionParameters
            .buildUpon()
            .setTrackTypeDisabled(trackType, false)
            .setOverrideForType(TrackSelectionOverride(group.mediaTrackGroup, listOf(chosen.trackIndex)))
            .build()
    }

    @JavascriptInterface
    fun setExternalSubtitle(url: String?) {
        if (released) return
        val trimmed = url?.trim().orEmpty()
        val resolved = if (trimmed.isEmpty()) null else (resolveSubtitleUrl(trimmed) ?: return)
        if (released) return
        mainHandler.post {
            if (released) return@post
            val mediaUrl = currentUrl ?: return@post
            val p = exoPlayer ?: return@post
            val posMs = if (isHibernated && hibernatedPositionMs > 0L) {
                hibernatedPositionMs
            } else {
                p.currentPosition.coerceAtLeast(0L)
            }
            val wasPlaying = !isHibernated &&
                p.playbackState != Player.STATE_ENDED &&
                lastEmittedState != "ended" &&
                p.playWhenReady
            isHibernated = false
            wakingPaused = !wasPlaying
            currentSubtitleUrl = resolved
            val prevActivePreloaded = activePreloadedSource
            activePreloadedSource = null
            val item = buildMediaItem(mediaUrl, currentSubtitleUrl)
            if (filmBehindMs < behindMs) {
                val source = DefaultMediaSourceFactory(context).createMediaSource(item)
                p.setMediaSource(ShorterBackBufferSource(source, builtBehindMs = behindMs, wantedBehindMs = filmBehindMs), posMs)
            } else {
                p.setMediaItem(item, posMs)
            }
            p.playWhenReady = wasPlaying
            p.prepare()
            releasePreviousActivePreloaded(prevActivePreloaded)
        }
    }

    @JavascriptInterface
    fun setSubtitleOffset(seconds: Double) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            subtitleOffsetMs = (seconds * 1000.0).toLong().coerceAtLeast(0L)
        }
    }

    @JavascriptInterface
    fun setVolume(level: Double) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            lastVolume = level.toFloat().coerceIn(0f, 1f)
            if (!isMuted) exoPlayer?.volume = lastVolume
        }
    }

    @JavascriptInterface
    fun setMuted(muted: Boolean) {
        if (released) return
        mainHandler.post {
            if (released) return@post
            isMuted = muted
            exoPlayer?.volume = if (muted) 0f else lastVolume
        }
    }

    @JavascriptInterface
    fun exit() {
        if (released) return
        mainHandler.post { if (!released) onExit() }
    }

    @JavascriptInterface
    fun openServerSettings() {
        if (released) return
        mainHandler.post { if (!released) onOpenServerSettings() }
    }

    /** Looks for a newer app now. The page hears "update" events: { state: "coming" | "ready" | "newest" | "failed" }. */
    @JavascriptInterface
    fun lookForUpdate() {
        if (released) return
        mainHandler.post {
            if (released) return@post
            onLookForUpdate { state -> dispatch("update", JSONObject().put("state", state)) }
        }
    }

    @JavascriptInterface
    fun canListen(): Boolean = try {
        if (released) false else canListenVoice()
    } catch (_: Exception) {
        false
    }

    @JavascriptInterface
    fun listen(language: String?) {
        if (released) return
        onListenVoice(language.orEmpty())
    }

    @JavascriptInterface
    fun stopListening() {
        if (released) return
        onStopListeningVoice()
    }

    /** The page put its focus in a field: a WebView opens no keyboard for that when nobody pressed anything. */
    @JavascriptInterface
    fun showKeyboard() {
        if (released) return
        mainHandler.post { if (!released) onShowKeyboard() }
    }

    fun onHostPause() {
        if (released) return
        if (startPart > 0.0) playsAfterStart = false else exoPlayer?.pause()
    }

    /**
     * Phone/tablet background pause (leaving without PiP, PiP closed with X, or screen locked):
     * pauses playback without discarding the film or sending `key: stop`, and tells the page
     * synchronously `state: paused` plus the current `time`.
     */
    fun pauseForBackground() {
        if (released) return
        if (swapCoordinator.isSwapping()) {
            stopSwapForHostLeave()
        }
        if (!hasActiveMedia()) return
        mainHandler.removeCallbacks(timeTicker)
        if (startPart > 0.0) {
            playsAfterStart = false
        }
        val p = exoPlayer
        p?.pause()
        if (lastEmittedState != "ended" && lastEmittedState != "error" && lastEmittedState != "idle") {
            if (lastEmittedState != "paused") {
                lastEmittedState = "paused"
                dispatchImmediate("state", JSONObject().put("state", "paused"))
            }
            if (p != null) {
                emitTimeImmediate(p)
            }
        }
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    /**
     * Called after 3 minutes in the background on a phone/tablet: stops ExoPlayer to return
     * hardware decoders and buffers while keeping the MediaItem, position, tracks, and volume.
     */
    fun releaseDecoderForBackground() {
        if (released) return
        cancelSwapAndWarm()
        if (isHibernated) return
        val p = exoPlayer ?: return
        if (currentUrl == null) return
        mainHandler.removeCallbacks(timeTicker)
        hibernatedPositionMs = if (!currentIsLive) p.currentPosition.coerceAtLeast(0L) else C.TIME_UNSET
        isHibernated = true
        wakingPaused = false
        p.playWhenReady = false
        p.stop()
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    /**
     * Called when returning to the foreground on a phone/tablet: if the decoder was released after
     * 3 minutes in background, prepares the kept MediaItem again, paused, at the same place, with
     * the same audio track, subtitle selection, and volume.
     */
    fun restoreDecoderOnForeground() {
        if (released || !isHibernated) return
        isHibernated = false
        val p = exoPlayer ?: return
        if (currentUrl == null) return
        wakingPaused = true
        p.playWhenReady = false
        p.volume = if (isMuted) 0f else lastVolume
        seekToKeptPlace(p)
        p.prepare()
        onPlaybackMetaChanged()
    }

    /** Live TV that was paused for a while goes on with what is on now. */
    private fun catchUpWithLive(p: ExoPlayer) {
        if (!currentIsLive || p.playWhenReady || livePausedAtMs == 0L) return
        if (SystemClock.elapsedRealtime() - livePausedAtMs >= LIVE_PAUSE_MS) p.seekToDefaultPosition()
    }

    /** A film goes on where it was; live TV goes on with what is on now. */
    private fun seekToKeptPlace(p: ExoPlayer) {
        if (currentIsLive) {
            p.seekToDefaultPosition()
        } else if (hibernatedPositionMs > 0L) {
            p.seekTo(hibernatedPositionMs)
        }
    }

    fun togglePlayPause() {
        if (released) return
        val p = exoPlayer ?: return
        if (startPart > 0.0) {
            playsAfterStart = !playsAfterStart
            onPlaybackMetaChanged()
            return
        }
        if (isHibernated) {
            play()
            return
        }
        if (p.isPlaying || (p.playWhenReady && p.playbackState == Player.STATE_BUFFERING)) {
            p.pause()
        } else {
            wakingPaused = false
            if (p.playbackState == Player.STATE_ENDED) {
                p.seekTo(0L)
            } else if (p.playbackState == Player.STATE_IDLE && currentUrl != null) {
                p.prepare()
            }
            catchUpWithLive(p)
            p.play()
        }
    }

    fun seekRelative(deltaMs: Long) {
        if (released) return
        val p = exoPlayer ?: return
        if (currentUrl == null || isHibernated) return
        if (currentIsLive && !p.isCurrentMediaItemSeekable) return
        val dur = p.duration
        val validDur = if (dur == C.TIME_UNSET || dur < 0L) 0L else dur
        val target = PhonePlaybackPolicy.seekTargetMs(p.currentPosition, deltaMs, validDur)
        p.seekTo(target)
        lastKnownPositionMs = target
        if (startPart > 0.0) {
            startPart = 0.0
            p.playWhenReady = playsAfterStart
        }
        emitTime(p)
        val snap = refreshMainSnapshot()
        if (swapCoordinator.phase != SwapPhase.IDLE) {
            applySwapAction(swapCoordinator.onTick(SystemClock.elapsedRealtime(), snap))
            scheduleSwapMaintenance()
        }
    }

    /**
     * Called synchronously on the UI thread when the TV sleeps or Home is pressed:
     * stops ExoPlayer immediately, restores the opaque page surface, and informs the
     * page synchronously so playback stops cleanly and returning never shows a black screen.
     */
    fun stopForBackground() {
        if (released) return
        hostStopped = true
        val hadMedia = hasActiveMedia()
        cancelSwapAndWarm()
        filmGeneration++
        startPart = 0.0
        hasReachedReady = false
        isHibernated = false
        hibernatedPositionMs = C.TIME_UNSET
        wakingPaused = false
        isOpenedAgain = false
        oldFilmBroken = false
        oldFilmStill = false
        awaitingSwapReady = false
        emittedTracksSinceTakeover = false
        lastKnownPositionMs = 0L
        currentIsLive = false
        currentIsTrailer = false
        videoWidth = 0
        videoHeight = 0
        videoPixelRatio = 1f
        mainHandler.removeCallbacks(timeTicker)
        playerView.setKeepContentOnPlayerReset(false)
        val prevActivePreloaded = activePreloadedSource
        activePreloadedSource = null
        exoPlayer?.let { p ->
            p.stop()
            p.clearMediaItems()
        }
        releasePreviousActivePreloaded(prevActivePreloaded)
        currentUrl = null
        currentKeptKey = null
        currentWords = null
        currentSubtitleUrl = null
        playerView.subtitleView?.visibility = View.GONE
        onVideoVisible(false)
        if (hadMedia) {
            dispatchImmediate("cue", JSONObject().put("text", "").put("duration", 0))
            if (lastEmittedState != "idle") {
                lastEmittedState = "idle"
                dispatchImmediate("state", JSONObject().put("state", "idle"))
            }
            dispatchImmediate("key", JSONObject().put("action", "stop"))
        }
        refreshMainSnapshot()
        onPlaybackMetaChanged()
    }

    /** Tears down ExoPlayer and preloads so `ensurePlayer` can build anew without ending the bridge. */
    private fun releasePlayer() {
        pendingSwapSpec = null
        applySwapAction(swapCoordinator.onCancel())
        releaseAllPendingPreloads()
        mainHandler.removeCallbacks(swapTicker)
        mainHandler.removeCallbacks(warmIdleExpiry)
        mainHandler.removeCallbacks(swapTimeoutRunnable)
        filmGeneration++
        isHibernated = false
        hibernatedPositionMs = C.TIME_UNSET
        wakingPaused = false
        awaitingSwapReady = false
        mainHandler.removeCallbacks(timeTicker)
        playerView.setKeepContentOnPlayerReset(false)
        playerView.player = null
        val prevActivePreloaded = activePreloadedSource
        activePreloadedSource = null
        exoPlayer?.let { p ->
            if (prevActivePreloaded != null) {
                p.clearMediaItems()
                prevActivePreloaded.releasePreloadMediaSource()
            }
            p.release()
        }
        exoPlayer = null
        playerLoadControl = null
        preloadTrackSelector?.release()
        preloadTrackSelector = null
        refreshMainSnapshot()
    }

    /** Ends the bridge on Activity destroy and takes back any work posted to `mainHandler`. */
    fun release() {
        released = true
        releasePlayer()
        mainHandler.removeCallbacksAndMessages(null)
    }

    private companion object {
        const val STEP_BACK_MS = 300L

        /** How often the page hears how far the film is filled while it only loads. */
        const val LOADING_TICK_MS = 500L

        /** Shorter than this and live TV just goes on: nobody misses a few seconds, and it plays at once. */
        const val LIVE_PAUSE_MS = 30_000L

        /** How often an in-flight swap checks playback position and timeout. */
        const val SWAP_TICK_MS = 150L

        /** How often a priority-paused warm checks whether the playing film has > 8 s ahead again. */
        const val WARM_TICK_MS = 500L

        /** How far past its start the version that is being loaded says where it can begin cleanly. */
        const val KEYS_AHEAD_US = 60_000_000L
        const val KEYS_MAX = 120
    }
}

/**
 * Phone/tablet extension of CouchPlayerBridge that exposes kept-on-phone downloads,
 * offline connectivity state, legacy DownloadManager handover, and turn(on) landscape playback.
 * Intentionally not instantiated on Android TV.
 */
@OptIn(UnstableApi::class)
class CouchPhonePlayerBridge(
    context: Context,
    playerView: PlayerView,
    webView: WebView,
    onVideoVisible: (Boolean) -> Unit,
    onExit: () -> Unit,
    onOpenServerSettings: () -> Unit,
    getUpdateWaiting: () -> String? = { null },
    getUpdatesAllowed: () -> Boolean = { false },
    canListenVoice: () -> Boolean = { false },
    onListenVoice: (String) -> Unit = {},
    onStopListeningVoice: () -> Unit = {},
    onLookForUpdate: ((String) -> Unit) -> Unit = {},
    onPlaybackMetaChanged: () -> Unit = {},
    resolveKeptMedia: (String) -> KeptPlayable? = { null },
    verifyKeptStillPresent: (String) -> Boolean = { true },
    resolveKeptSubtitleUrl: (String) -> String? = { null },
    private val onDownload: (String, String) -> Boolean,
    private val onTurn: (Boolean) -> Unit = {},
    private val onKeep: (String) -> Boolean = { false },
    private val onKeepStop: (String) -> Unit = {},
    private val onKeepRemove: (String) -> Unit = {},
    private val onKeepNow: (String) -> Unit = {},
    private val getKept: () -> String = { "[]" },
    private val getOnline: () -> Boolean = { true },
) : CouchPlayerBridge(
    context,
    false,
    playerView,
    webView,
    onVideoVisible,
    onExit,
    onOpenServerSettings,
    getUpdateWaiting,
    getUpdatesAllowed,
    canListenVoice,
    onListenVoice,
    onStopListeningVoice,
    onLookForUpdate,
    onPlaybackMetaChanged,
    resolveKeptMedia,
    verifyKeptStillPresent,
    resolveKeptSubtitleUrl,
) {

    @JavascriptInterface
    override fun canKeep(): Boolean = true

    @JavascriptInterface
    fun keep(specJson: String?): Boolean = if (released) false else onKeep(specJson.orEmpty())

    @JavascriptInterface
    fun keepStop(key: String?) {
        if (released) return
        val clean = key?.trim().orEmpty()
        if (clean.isNotEmpty()) onKeepStop(clean)
    }

    @JavascriptInterface
    fun keepRemove(key: String?) {
        if (released) return
        val clean = key?.trim().orEmpty()
        if (clean.isNotEmpty()) onKeepRemove(clean)
    }

    @JavascriptInterface
    fun keepNow(key: String?) {
        if (released) return
        val clean = key?.trim().orEmpty()
        if (clean.isNotEmpty()) onKeepNow(clean)
    }

    @JavascriptInterface
    fun kept(): String = if (released) "[]" else getKept()

    @JavascriptInterface
    fun online(): Boolean = if (released) false else getOnline()

    @JavascriptInterface
    fun download(address: String?, name: String?): Boolean {
        if (released) return false
        val url = address?.trim().orEmpty()
        if (url.isEmpty()) return false
        return onDownload(url, name.orEmpty())
    }

    @JavascriptInterface
    fun turn(on: Boolean) {
        if (released) return
        mainHandler.post { if (!released) onTurn(on) }
    }
}
