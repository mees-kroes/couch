package org.couch.shell

import kotlin.math.abs
import kotlin.math.roundToInt

enum class PlaybackKind {
    NONE,
    PLAYING,
    PAUSED,
    TRAILER,
    ENDED,
    ERROR,
}

/** How long the film keeps the screen of a phone on. */
enum class Awake {
    /** For as long as this lasts. */
    ALWAYS,

    /** For a few minutes. */
    A_WHILE,

    /** Not at all: the phone does what it always does. */
    NO,
}

enum class LeaveTrigger {
    USER_LEAVE_HINT,
    STOP_IN_BG,
    PIP_CLOSE_BUTTON,
    SCREEN_LOCK,
}

enum class BackgroundAction {
    STOP_AND_NOTIFY_PAGE,
    ENTER_PIP,
    KEEP_IN_PIP_AUTO,
    PAUSE_AND_KEEP,
    NONE,
}

data class AspectRatio(
    val width: Int,
    val height: Int,
) {
    fun asDouble(): Double = width.toDouble() / height.toDouble()
}

data class LeaveOutcome(
    val action: BackgroundAction,
    val scheduleWebViewPauseMs: Long?,
    val scheduleDecoderReleaseMs: Long?,
)

/**
 * Pure phone/tablet background playback, picture-in-picture, aspect-ratio, and timer rules.
 * Kept free of Android framework dependencies so every branch is verified by JVM unit tests.
 *
 * TV behaviour stays unchanged: TV never enters PiP, stops playback on background, notifies the
 * page synchronously with `key: stop`, and pauses WebView immediately.
 */
object PhonePlaybackPolicy {

    const val PIP_MIN_SDK = 26
    const val PIP_AUTO_ENTER_MIN_SDK = 31
    const val MIN_ASPECT_RATIO = 0.42
    const val MAX_ASPECT_RATIO = 2.39
    const val WEBVIEW_PAUSE_DELAY_MS = 8_000L
    const val DECODER_RELEASE_DELAY_MS = 3L * 60L * 1000L
    const val PIP_SEEK_STEP_MS = 10_000L

    fun canOfferPip(
        isTv: Boolean,
        sdkInt: Int,
        hasPipFeature: Boolean,
        pipAllowedBySettings: Boolean,
        playback: PlaybackKind,
        hasVisibleOverlay: Boolean,
        isFinishing: Boolean,
    ): Boolean {
        if (isTv) return false
        if (sdkInt < PIP_MIN_SDK) return false
        if (!hasPipFeature || !pipAllowedBySettings) return false
        if (hasVisibleOverlay || isFinishing) return false
        return playback == PlaybackKind.PLAYING
    }

    fun shouldEnableAutoEnterPip(
        isTv: Boolean,
        sdkInt: Int,
        hasPipFeature: Boolean,
        pipAllowedBySettings: Boolean,
        playback: PlaybackKind,
        hasVisibleOverlay: Boolean,
        isFinishing: Boolean,
    ): Boolean {
        return sdkInt >= PIP_AUTO_ENTER_MIN_SDK && canOfferPip(
            isTv = isTv,
            sdkInt = sdkInt,
            hasPipFeature = hasPipFeature,
            pipAllowedBySettings = pipAllowedBySettings,
            playback = playback,
            hasVisibleOverlay = hasVisibleOverlay,
            isFinishing = isFinishing,
        )
    }

    fun decideLeave(
        isTv: Boolean,
        sdkInt: Int,
        trigger: LeaveTrigger,
        playback: PlaybackKind,
        hasLoadedMedia: Boolean,
        hasPipFeature: Boolean,
        pipAllowedBySettings: Boolean,
        hasVisibleOverlay: Boolean,
        inPipMode: Boolean,
        isFinishing: Boolean,
    ): LeaveOutcome {
        if (isTv) {
            return when (trigger) {
                LeaveTrigger.STOP_IN_BG -> LeaveOutcome(
                    action = BackgroundAction.STOP_AND_NOTIFY_PAGE,
                    scheduleWebViewPauseMs = 0L,
                    scheduleDecoderReleaseMs = null,
                )
                else -> LeaveOutcome(
                    action = BackgroundAction.NONE,
                    scheduleWebViewPauseMs = null,
                    scheduleDecoderReleaseMs = null,
                )
            }
        }

        return when (trigger) {
            LeaveTrigger.USER_LEAVE_HINT -> {
                if (inPipMode) {
                    LeaveOutcome(BackgroundAction.NONE, null, null)
                } else if (canOfferPip(
                        isTv = false,
                        sdkInt = sdkInt,
                        hasPipFeature = hasPipFeature,
                        pipAllowedBySettings = pipAllowedBySettings,
                        playback = playback,
                        hasVisibleOverlay = hasVisibleOverlay,
                        isFinishing = isFinishing,
                    )
                ) {
                    if (sdkInt >= PIP_AUTO_ENTER_MIN_SDK) {
                        LeaveOutcome(BackgroundAction.KEEP_IN_PIP_AUTO, null, null)
                    } else {
                        LeaveOutcome(BackgroundAction.ENTER_PIP, null, null)
                    }
                } else {
                    LeaveOutcome(BackgroundAction.NONE, null, null)
                }
            }

            LeaveTrigger.SCREEN_LOCK -> {
                val shouldPause = playback == PlaybackKind.PLAYING
                LeaveOutcome(
                    action = if (shouldPause) BackgroundAction.PAUSE_AND_KEEP else BackgroundAction.NONE,
                    scheduleWebViewPauseMs = null,
                    scheduleDecoderReleaseMs = null,
                )
            }

            LeaveTrigger.PIP_CLOSE_BUTTON, LeaveTrigger.STOP_IN_BG -> {
                LeaveOutcome(
                    action = if (hasLoadedMedia) BackgroundAction.PAUSE_AND_KEEP else BackgroundAction.NONE,
                    scheduleWebViewPauseMs = WEBVIEW_PAUSE_DELAY_MS,
                    scheduleDecoderReleaseMs = if (hasLoadedMedia) DECODER_RELEASE_DELAY_MS else null,
                )
            }
        }
    }

    /** TV pauses in onPause() as before; phones wait for onStop()/screen lock so PiP keeps playing. */
    fun shouldPauseOnHostPause(isTv: Boolean): Boolean = isTv

    /** Fired when the 8-second phone WebView pause timer elapses. */
    fun shouldPauseWebViewAfterDelay(
        isTv: Boolean,
        isActivityStarted: Boolean,
        inPipMode: Boolean,
    ): Boolean = !isTv && !isActivityStarted && !inPipMode

    /** Fired when the 3-minute phone decoder release timer elapses. */
    fun shouldReleaseDecoderAfterDelay(
        isTv: Boolean,
        isActivityStarted: Boolean,
        inPipMode: Boolean,
        hasLoadedMedia: Boolean,
    ): Boolean = !isTv && !isActivityStarted && !inPipMode && hasLoadedMedia

    /**
     * While a film plays or is being opened the screen stays on. While the player still looks for one, and paused or at
     * its end, it stays on for a few minutes more: somebody who gets a drink comes back to a film, not to a locked phone.
     * After that it may go dark like always. A small window that is paused holds nothing: there the phone is used for
     * something else.
     */
    fun awakeFor(playback: PlaybackKind, hasLoadedMedia: Boolean, isTurned: Boolean, inPipMode: Boolean): Awake = when (playback) {
        PlaybackKind.PLAYING, PlaybackKind.TRAILER -> Awake.ALWAYS
        PlaybackKind.PAUSED, PlaybackKind.ENDED, PlaybackKind.ERROR -> if (inPipMode) Awake.NO else Awake.A_WHILE
        PlaybackKind.NONE -> if (hasLoadedMedia) Awake.ALWAYS else if (isTurned) Awake.A_WHILE else Awake.NO
    }

    /**
     * Classifies what the player is doing right now so trailers that are paused, ended, or broken
     * get the same few minutes of screen-on as a film while running trailers stay on without PiP.
     */
    fun playbackKind(
        hasUrl: Boolean,
        isTrailer: Boolean,
        hasPlayer: Boolean,
        awaitingSwapReady: Boolean,
        playWhenReady: Boolean,
        lastEmittedState: String,
        isHibernated: Boolean,
        isPlaying: Boolean,
        isBuffering: Boolean,
        hasReachedReady: Boolean,
    ): PlaybackKind {
        if (!hasUrl) return PlaybackKind.NONE
        if (!hasPlayer) return if (isTrailer) PlaybackKind.TRAILER else PlaybackKind.NONE
        if (awaitingSwapReady) {
            return when {
                !playWhenReady -> PlaybackKind.PAUSED
                isTrailer -> PlaybackKind.TRAILER
                else -> PlaybackKind.PLAYING
            }
        }
        if (lastEmittedState == "error") return PlaybackKind.ERROR
        if (lastEmittedState == "ended") return PlaybackKind.ENDED
        if (isHibernated) return PlaybackKind.PAUSED
        if (isPlaying || (playWhenReady && isBuffering && hasReachedReady)) {
            return if (isTrailer) PlaybackKind.TRAILER else PlaybackKind.PLAYING
        }
        if (hasReachedReady || lastEmittedState == "paused") return PlaybackKind.PAUSED
        return if (isTrailer) PlaybackKind.TRAILER else PlaybackKind.NONE
    }

    /**
     * For an old phone WebView: open `/t56/` when the live probe answered, or — without a connection
     * or when the probe failed — open the address the cached offline copy on the phone was made for.
     */
    fun shouldUseLegacyOfflineAware(
        isOnline: Boolean,
        probeSucceeded: Boolean?,
        cachedBasePath: String?,
    ): Boolean {
        if (isOnline && probeSucceeded == true) return true
        if (!cachedBasePath.isNullOrBlank()) {
            val clean = cachedBasePath.trim().trimEnd('/')
            return clean == "/t56" || clean == "t56"
        }
        return false
    }

    /** On PiP exit, only restore the WebView when returning to full screen (not after X-close). */
    fun shouldRestoreWebViewOnPipExit(
        isActivityStarted: Boolean,
        hasVisibleOverlay: Boolean,
        hasServer: Boolean,
    ): Boolean = isActivityStarted && !hasVisibleOverlay && hasServer

    /**
     * Clamps video dimensions to Android's safe PiP aspect-ratio range [0.42, 2.39].
     * Falls back to 16:9 until a valid video size is known.
     */
    fun clampAspectRatio(
        width: Int,
        height: Int,
        pixelWidthHeightRatio: Float = 1f,
    ): AspectRatio {
        if (width <= 0 || height <= 0) return AspectRatio(16, 9)
        if (!pixelWidthHeightRatio.isFinite() || pixelWidthHeightRatio <= 0f) return AspectRatio(16, 9)

        val ratio = (width.toDouble() * pixelWidthHeightRatio.toDouble()) / height.toDouble()
        if (!ratio.isFinite() || ratio <= 0.0) return AspectRatio(16, 9)

        if (ratio <= MIN_ASPECT_RATIO) return AspectRatio(21, 50)   // 0.42
        if (ratio >= MAX_ASPECT_RATIO) return AspectRatio(239, 100) // 2.39

        if (abs(pixelWidthHeightRatio - 1f) < 1e-4f) {
            val g = gcd(width, height)
            return AspectRatio(width / g, height / g)
        }

        val scaledW = (ratio * 1000.0).roundToInt().coerceIn(420, 2390)
        val g = gcd(scaledW, 1000)
        return AspectRatio(scaledW / g, 1000 / g)
    }

    /** Target position in milliseconds for a relative seek (e.g. -10 s / +10 s in PiP). */
    fun seekTargetMs(currentPosMs: Long, deltaMs: Long, durationMs: Long): Long {
        val base = currentPosMs.coerceAtLeast(0L)
        val raw = (base + deltaMs).coerceAtLeast(0L)
        return if (durationMs > 0L) raw.coerceAtMost(durationMs) else raw
    }

    private fun gcd(a: Int, b: Int): Int {
        var x = abs(a)
        var y = abs(b)
        while (y != 0) {
            val t = x % y
            x = y
            y = t
        }
        return if (x == 0) 1 else x
    }
}
