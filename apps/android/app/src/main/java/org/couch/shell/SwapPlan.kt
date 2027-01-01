package org.couch.shell

/**
 * Snapshot of what plays on screen right now, read both on the main thread and from Media3's preload looper.
 * Kept free of Android imports so every branch is verified by plain JVM unit tests.
 */
data class MainFilmState @JvmOverloads constructor(
    val hasFilm: Boolean,
    /** Playing forward right now (playWhenReady, ready, not standing still or broken). */
    val isPlaying: Boolean,
    /** Waiting on the network while wanting to play (must go first before warming anything else). */
    val isBuffering: Boolean,
    /** Paused by the user (or hibernated). */
    val isPaused: Boolean,
    /** Stands still (StillWatch tripped), broke (error), idle, or ended. */
    val isStillOrBroken: Boolean,
    val positionMs: Long,
    val bufferedAheadMs: Long,
    /** 0 or negative when the length is unknown. */
    val durationMs: Long,
    /** Reached the end of the film: never starts by itself even though ExoPlayer keeps playWhenReady true. */
    val isEnded: Boolean = false,
) {
    companion object {
        val NONE = MainFilmState(
            hasFilm = false,
            isPlaying = false,
            isBuffering = false,
            isPaused = false,
            isStillOrBroken = false,
            positionMs = 0L,
            bufferedAheadMs = 0L,
            durationMs = 0L,
        )
    }
}

enum class SwapPhase {
    IDLE,
    WARM,
    SWAP,
}

data class PreloadTarget(
    val slotId: Long,
    val url: String,
    val startMs: Long,
    val fileBytes: Long,
    val fileDurationMs: Long,
)

sealed class SwapAction {
    data object None : SwapAction()
    data class ReleaseSlot(val slotId: Long) : SwapAction()
    data class StartPreload(
        val releaseSlotId: Long?,
        val target: PreloadTarget,
        val startLoadingNow: Boolean,
    ) : SwapAction()

    data class ResumePreload(
        val slotId: Long,
        val startMs: Long,
    ) : SwapAction()

    data class TakeOver(
        val slotId: Long,
        val positionMs: Long,
        val preloadedStartMs: Long,
        val tracksSelected: Boolean,
        val playWhenReady: Boolean,
        val useFallbackStartPart: Boolean,
    ) : SwapAction()

    data class SwapFailed(
        val releaseSlotId: Long?,
        val code: String,
        val message: String,
        val deferredOldErrorCode: String?,
        val deferredOldErrorMessage: String?,
    ) : SwapAction()
}

sealed class LoadReuseDecision {
    data object Fresh : LoadReuseDecision()
    data class ReleaseAndFresh(val releaseSlotId: Long) : LoadReuseDecision()
    data class Reuse(
        val slotId: Long,
        val preloadedStartMs: Long,
        val tracksSelected: Boolean,
        val startMs: Long,
    ) : LoadReuseDecision()
}

/**
 * Plain limits and predicates for warming and swapping to another version of a film.
 * No Android imports so every boundary condition is verified by JVM unit tests.
 */
object SwapPlan {
    private const val MB = 1024L * 1024L

    const val WARM_MAX_BUFFER_MS = 20_000L
    const val WARM_MAX_BYTES_PHONE = 24L * MB
    const val WARM_MAX_BYTES_LOW = 12L * MB
    const val MAIN_MIN_AHEAD_MS = 8_000L
    const val WARM_IDLE_MS = 120_000L

    const val SWAP_MIN_BUFFER_MS = 1_500L
    const val SWAP_TIMEOUT_MS = 20_000L
    const val SWAP_AIM_AHEAD_MS = 1_500L
    const val SWAP_EARLY_TAKEOVER_MS = 200L
    const val SWAP_MAX_FORWARD_MS = 300L
    const val SWAP_MAX_BACK_MS = 500L
    const val SWAP_BUFFER_CUSHION_MS = 4_000L
    const val SWAP_MAX_BUFFER_MS = 20_000L

    const val WARM_REUSE_SLOP_MS = 2_000L
    const val SWAP_ADOPT_SLOP_MS = 3_000L

    /** What was loaded quietly may be this far behind the film: catching up is quicker than starting anew. */
    const val SWAP_CATCH_UP_MS = 3_000L
    const val SWAP_EXACT_SNAP_MS = 50L
    const val SWAP_REAIM_BEHIND_MS = 500L
    const val SWAP_REAIM_AHEAD_MS = 15_000L

    // Android ComponentCallbacks2 trim level numbers (mirrored here so tests need no Android stub).
    const val TRIM_MEMORY_RUNNING_MODERATE = 5
    const val TRIM_MEMORY_RUNNING_LOW = 10
    const val TRIM_MEMORY_RUNNING_CRITICAL = 15
    const val TRIM_MEMORY_UI_HIDDEN = 20
    const val TRIM_MEMORY_BACKGROUND = 40
    const val TRIM_MEMORY_MODERATE = 60
    const val TRIM_MEMORY_COMPLETE = 80

    private const val KEY_WAIT_TV_MS = 5_000L
    private const val KEY_WAIT_PHONE_MS = 3_000L

    /**
     * Loads about one second of film between two looks. Every look waits for a turn of the player, which takes long on
     * a slow device, so many small steps would hold up a fast line.
     */
    fun checkEveryBytes(fileBytes: Long, fileDurationMs: Long): Int {
        if (fileBytes <= 0L || fileDurationMs <= 0L) return (MB / 2).toInt()
        return (fileBytes.toDouble() * 1_000.0 / fileDurationMs.toDouble()).toLong().coerceIn(MB / 4, 2L * MB).toInt()
    }

    /**
     * Only some pictures of a film can be shown without the ones before them. A version that begins anywhere else first
     * works through everything since the last of those, and all that time the picture stands still.
     *
     * True: take over here, that is little work. False: let the film go on, such a picture comes soon.
     * A phone works through ten seconds in less than one, a television needs three or four.
     */
    fun takesOverHere(sinceKeyMs: Long, untilKeyMs: Long, isTv: Boolean): Boolean {
        if (untilKeyMs > if (isTv) KEY_WAIT_TV_MS else KEY_WAIT_PHONE_MS) return true
        return if (isTv) sinceKeyMs <= untilKeyMs else sinceKeyMs * 3L <= untilKeyMs * 10L
    }

    const val CODE_STOOD_STILL = "STOOD_STILL"
    const val CODE_TOO_HEAVY = "TOO_HEAVY"
    const val CODE_LEFT_APP = "LEFT_APP"
    const val CODE_FILM_ENDED = "FILM_ENDED"

    fun shouldStopPlayerOnDeferredError(code: String?): Boolean = code == CODE_STOOD_STILL

    /**
     * Memory share for an in-flight swap while the current film plays: half leaves half free for what plays
     * (64 MB TV: 17.5 + 17.5 = 35 MB; 128 MB TV: 35 + 35 = 70 MB; phone: 92 + 92 = 184 MB); broken/still/absent takes all.
     */
    fun maxSwapBytes(bufferBytes: Int, main: MainFilmState): Long {
        val total = bufferBytes.coerceAtLeast(0).toLong()
        if (!main.hasFilm || main.isStillOrBroken) return total
        return total / 2L
    }

    fun maxWarmBytes(isTv: Boolean, isLowRamDevice: Boolean): Long =
        if (isTv || isLowRamDevice) WARM_MAX_BYTES_LOW else WARM_MAX_BYTES_PHONE

    /** Live TV and trailers never swap seamlessly: they simply open with `load`. */
    fun shouldUseLoadInsteadOfSwap(
        currentIsLive: Boolean,
        currentIsTrailer: Boolean,
        nextIsLive: Boolean,
        nextIsTrailer: Boolean,
    ): Boolean = currentIsLive || currentIsTrailer || nextIsLive || nextIsTrailer

    /**
     * Memory running low or the app going to background drops warm buffers,
     * except UI_HIDDEN while in the small floating window (PiP is not the background).
     */
    fun shouldDropWarmOnTrimMemory(level: Int, inPipMode: Boolean): Boolean = when {
        level == TRIM_MEMORY_UI_HIDDEN -> !inPipMode
        level >= TRIM_MEMORY_RUNNING_LOW -> true
        else -> false
    }

    /**
     * What plays on screen always goes first: warming only loads while the film that is on has more than 8 s
     * buffered ahead of it, or stands still, or is paused (or nothing is playing).
     */
    fun canWarmLoadNow(main: MainFilmState): Boolean {
        if (!main.hasFilm) return true
        if (main.isPaused || main.isStillOrBroken) return true
        if (main.isPlaying || main.isBuffering) return main.bufferedAheadMs > MAIN_MIN_AHEAD_MS
        return true
    }

    fun estimatedBytes(
        allocatedBytes: Long,
        bufferedDurationMs: Long,
        fileBytes: Long,
        fileDurationMs: Long,
    ): Long {
        if (allocatedBytes > 0L) return allocatedBytes
        if (bufferedDurationMs > 0L && fileBytes > 0L && fileDurationMs > 0L) {
            return ((bufferedDurationMs.toDouble() * fileBytes) / fileDurationMs).toLong().coerceAtLeast(0L)
        }
        return 0L
    }

    /** Where a cold swap aims: a little ahead when playing on, right here when paused/stalled/broken. */
    fun aimTargetMs(main: MainFilmState, fallbackStartMs: Long): Long {
        if (!main.hasFilm) return fallbackStartMs.coerceAtLeast(0L)
        val pos = main.positionMs.coerceAtLeast(0L)
        val isMoving = main.isPlaying && !main.isPaused && !main.isEnded && !main.isBuffering && !main.isStillOrBroken
        if (!isMoving) return pos
        val aimed = pos + SWAP_AIM_AHEAD_MS
        return if (main.durationMs > 0L) {
            minOf(aimed, (main.durationMs - 1_000L).coerceAtLeast(pos))
        } else {
            aimed
        }
    }

    /**
     * Called synchronously from PreloadMediaSource.PreloadControl on the playback looper.
     *
     * Returns whether the preloader should fetch the next chunk now, plus why it stopped when false.
     */
    enum class ContinueDecision {
        CONTINUE,
        PAUSE_FOR_PRIORITY,
        STOP_AT_LIMIT,
        TOO_HEAVY,
    }

    fun decideContinueLoading(
        phase: SwapPhase,
        preloadStartMs: Long,
        bufferedDurationMs: Long,
        allocatedBytes: Long,
        fileBytes: Long,
        fileDurationMs: Long,
        maxWarmBytes: Long,
        bufferBytes: Int,
        main: MainFilmState,
    ): ContinueDecision = when (phase) {
        SwapPhase.IDLE -> ContinueDecision.STOP_AT_LIMIT
        SwapPhase.WARM -> {
            if (!canWarmLoadNow(main)) {
                ContinueDecision.PAUSE_FOR_PRIORITY
            } else if (bufferedDurationMs >= WARM_MAX_BUFFER_MS) {
                ContinueDecision.STOP_AT_LIMIT
            } else if (estimatedBytes(allocatedBytes, bufferedDurationMs, fileBytes, fileDurationMs) >= maxWarmBytes) {
                ContinueDecision.STOP_AT_LIMIT
            } else {
                ContinueDecision.CONTINUE
            }
        }
        SwapPhase.SWAP -> {
            // Pre-roll frames before preloadStartMs give negative bufferedDurationMs: keep loading past them.
            val bufferedEndMs = (preloadStartMs + bufferedDurationMs).coerceAtLeast(0L)
            val anchorMs = if (main.hasFilm) maxOf(main.positionMs.coerceAtLeast(0L), preloadStartMs) else preloadStartMs
            val neededEndMs = anchorMs + SWAP_BUFFER_CUSHION_MS
            val minNeededEndMs = anchorMs + SWAP_MIN_BUFFER_MS
            val hardEndMs = preloadStartMs + SWAP_MAX_BUFFER_MS
            val maxBytes = maxSwapBytes(bufferBytes, main)
            val usedBytes = estimatedBytes(allocatedBytes, bufferedDurationMs, fileBytes, fileDurationMs)
            when {
                maxBytes > 0L && usedBytes >= maxBytes ->
                    if (bufferedEndMs < minNeededEndMs) ContinueDecision.TOO_HEAVY else ContinueDecision.STOP_AT_LIMIT
                bufferedEndMs < minNeededEndMs -> ContinueDecision.CONTINUE
                bufferedEndMs < minOf(neededEndMs, hardEndMs) -> ContinueDecision.CONTINUE
                else -> ContinueDecision.STOP_AT_LIMIT
            }
        }
    }
}

/**
 * Pure state machine for warming and swapping to another version of the film.
 * All time values are monotonic milliseconds (SystemClock.elapsedRealtime() on Android).
 */
class SwapCoordinator(
    private val isTv: Boolean,
    isLowRamDevice: Boolean,
) {
    val maxWarmBytes: Long = SwapPlan.maxWarmBytes(isTv, isLowRamDevice)

    private data class Slot(
        val id: Long,
        val url: String,
        val startMs: Long,
        val fileBytes: Long,
        val fileDurationMs: Long,
        var preloadStarted: Boolean,
        var tracksSelected: Boolean = false,
        var bufferedEndMs: Long = startMs,
        var loadedToEnd: Boolean = false,
        var pausedForPriority: Boolean = false,
        var pausedAtLimit: Boolean = false,
        /** Where this version can begin without working through earlier pictures, in order. Empty when unknown. */
        var keysMs: List<Long> = emptyList(),
    )

    var phase: SwapPhase = SwapPhase.IDLE
        private set

    private var nextSlotId: Long = 1L
    private var slot: Slot? = null
    private var warmTouchedAtMs: Long = 0L
    private var swapDeadlineMs: Long = 0L
    private var swapAutoplay: Boolean = true
    private var swapHasStartPart: Boolean = false
    private var swapFallbackStartMs: Long = 0L
    private var deferredOldError: Pair<String, String>? = null

    fun activeSlotId(): Long? = slot?.id

    fun activeUrl(): String? = slot?.url

    fun isSwapping(): Boolean = phase == SwapPhase.SWAP

    fun isWarming(): Boolean = phase == SwapPhase.WARM

    fun warmIdleRemainingMs(nowMs: Long): Long? {
        if (phase != SwapPhase.WARM) return null
        return (warmTouchedAtMs + SwapPlan.WARM_IDLE_MS - nowMs).coerceAtLeast(0L)
    }

    fun swapTimeoutRemainingMs(nowMs: Long): Long? {
        if (phase != SwapPhase.SWAP) return null
        return (swapDeadlineMs - nowMs).coerceAtLeast(0L)
    }

    fun onWarm(
        nowMs: Long,
        url: String?,
        startMs: Long,
        fileBytes: Long,
        fileDurationMs: Long,
        currentPlayingUrl: String?,
        main: MainFilmState,
    ): SwapAction {
        val cleanUrl = url?.trim().orEmpty()
        if (cleanUrl.isEmpty()) {
            return onDropWarm()
        }
        // An active user swap always wins over background warming.
        if (phase == SwapPhase.SWAP) return SwapAction.None

        val targetStartMs = startMs.coerceAtLeast(0L)
        if (cleanUrl == currentPlayingUrl) {
            return onDropWarm()
        }

        val existing = slot
        if (phase == SwapPhase.WARM && existing != null && existing.url == cleanUrl) {
            warmTouchedAtMs = nowMs
            val covered = existing.startMs <= targetStartMs && (
                existing.loadedToEnd ||
                    targetStartMs <= existing.bufferedEndMs ||
                    (!existing.pausedAtLimit && targetStartMs <= existing.startMs + SwapPlan.WARM_REUSE_SLOP_MS)
                )
            if (covered) {
                if ((!existing.preloadStarted || existing.pausedForPriority) &&
                    !existing.loadedToEnd && !existing.pausedAtLimit && SwapPlan.canWarmLoadNow(main)
                ) {
                    existing.preloadStarted = true
                    existing.pausedForPriority = false
                    return SwapAction.ResumePreload(existing.id, existing.startMs)
                }
                return SwapAction.None
            }
            // Same address at a second that is not loaded yet: move it.
            val oldId = existing.id
            val startNow = SwapPlan.canWarmLoadNow(main)
            val fresh = newSlot(cleanUrl, targetStartMs, fileBytes, fileDurationMs, startNow)
            slot = fresh
            return SwapAction.StartPreload(
                releaseSlotId = oldId,
                target = fresh.toTarget(),
                startLoadingNow = startNow,
            )
        }

        val oldId = existing?.id
        val startNow = SwapPlan.canWarmLoadNow(main)
        val fresh = newSlot(cleanUrl, targetStartMs, fileBytes, fileDurationMs, startNow)
        phase = SwapPhase.WARM
        warmTouchedAtMs = nowMs
        slot = fresh
        return SwapAction.StartPreload(
            releaseSlotId = oldId,
            target = fresh.toTarget(),
            startLoadingNow = startNow,
        )
    }

    fun onSwap(
        nowMs: Long,
        url: String,
        fallbackStartMs: Long,
        hasStartPart: Boolean,
        autoplay: Boolean,
        fileBytes: Long,
        fileDurationMs: Long,
        main: MainFilmState,
    ): SwapAction {
        val cleanUrl = url.trim()
        val wasSwapping = phase == SwapPhase.SWAP
        if (!wasSwapping) {
            deferredOldError = null
        }
        swapDeadlineMs = nowMs + SwapPlan.SWAP_TIMEOUT_MS
        swapAutoplay = autoplay
        swapHasStartPart = hasStartPart
        swapFallbackStartMs = fallbackStartMs.coerceAtLeast(0L)

        val existing = slot
        val posMs = if (main.hasFilm) main.positionMs.coerceAtLeast(0L) else swapFallbackStartMs
        val isMoving = main.hasFilm && main.isPlaying && !main.isPaused && !main.isEnded && !main.isBuffering && !main.isStillOrBroken

        if (existing != null && existing.url == cleanUrl && canAdoptForSwap(existing, posMs, isMoving)) {
            phase = SwapPhase.SWAP
            val eval = evaluateSwap(nowMs, main)
            if (eval != SwapAction.None) return eval
            if (!existing.preloadStarted || existing.pausedForPriority || existing.pausedAtLimit) {
                if (!existing.loadedToEnd) {
                    existing.preloadStarted = true
                    existing.pausedForPriority = false
                    existing.pausedAtLimit = false
                    return SwapAction.ResumePreload(existing.id, existing.startMs)
                }
            }
            return SwapAction.None
        }

        val oldId = existing?.id
        val targetMs = if (!main.hasFilm && hasStartPart) 0L else SwapPlan.aimTargetMs(main, swapFallbackStartMs)
        val fresh = newSlot(cleanUrl, targetMs, fileBytes, fileDurationMs, startNow = true)
        phase = SwapPhase.SWAP
        slot = fresh
        return SwapAction.StartPreload(
            releaseSlotId = oldId,
            target = fresh.toTarget(),
            startLoadingNow = true,
        )
    }

    /** Where the version that is being loaded has pictures that need no others. */
    fun onKeys(slotId: Long, keysMs: List<Long>) {
        slot?.takeIf { it.id == slotId }?.keysMs = keysMs.sorted()
    }

    fun onPreloadProgress(
        nowMs: Long,
        slotId: Long,
        tracksSelected: Boolean,
        bufferedEndMs: Long,
        loadedToEnd: Boolean,
        pausedForPriority: Boolean,
        pausedAtLimit: Boolean,
        main: MainFilmState,
    ): SwapAction {
        val current = slot ?: return SwapAction.None
        if (current.id != slotId) return SwapAction.None
        current.tracksSelected = current.tracksSelected || tracksSelected
        current.bufferedEndMs = bufferedEndMs
        if (loadedToEnd) current.loadedToEnd = true
        current.pausedForPriority = pausedForPriority
        current.pausedAtLimit = pausedAtLimit
        return onTick(nowMs, main)
    }

    fun onPreloadError(slotId: Long, code: String, message: String): SwapAction {
        val current = slot ?: return SwapAction.None
        if (current.id != slotId) return SwapAction.None
        return when (phase) {
            SwapPhase.IDLE -> SwapAction.None
            SwapPhase.WARM -> {
                resetToIdle()
                SwapAction.ReleaseSlot(slotId)
            }
            SwapPhase.SWAP -> {
                val oldErr = deferredOldError
                resetToIdle()
                SwapAction.SwapFailed(
                    releaseSlotId = slotId,
                    code = code,
                    message = message,
                    deferredOldErrorCode = oldErr?.first,
                    deferredOldErrorMessage = oldErr?.second,
                )
            }
        }
    }

    /** Called when the old film breaks while a swap is already on its way. */
    fun onOldFilmError(nowMs: Long, code: String, message: String, main: MainFilmState): SwapAction {
        if (phase != SwapPhase.SWAP) return SwapAction.None
        if (deferredOldError == null) {
            deferredOldError = code to message
        }
        val brokenMain = main.copy(isPlaying = false, isBuffering = false, isStillOrBroken = true)
        return evaluateSwap(nowMs, brokenMain)
    }

    /** Called when StillWatch notices the old film standing still during a swap. */
    fun onOldFilmStill(
        nowMs: Long,
        gaveUp: Boolean,
        main: MainFilmState,
    ): SwapAction {
        if (phase != SwapPhase.SWAP) return SwapAction.None
        if (gaveUp && deferredOldError == null) {
            deferredOldError = SwapPlan.CODE_STOOD_STILL to "The film says it plays but does not move"
        }
        val stillMain = main.copy(isPlaying = false, isStillOrBroken = true)
        return evaluateSwap(nowMs, stillMain)
    }

    /** Called when the old film reaches its end: ends any running swap with FILM_ENDED before `ended`. */
    fun onOldFilmEnded(): SwapAction {
        if (phase != SwapPhase.SWAP) return SwapAction.None
        val oldId = slot?.id
        resetToIdle()
        return SwapAction.SwapFailed(
            releaseSlotId = oldId,
            code = SwapPlan.CODE_FILM_ENDED,
            message = "The film ended while switching",
            deferredOldErrorCode = null,
            deferredOldErrorMessage = null,
        )
    }

    /** Called when a swap request is rejected before preloading: cancels any prior slot and surfaces deferred errors. */
    fun onSwapRejected(code: String, message: String): SwapAction {
        val oldId = slot?.id
        val oldErr = if (phase == SwapPhase.SWAP) deferredOldError else null
        resetToIdle()
        return SwapAction.SwapFailed(
            releaseSlotId = oldId,
            code = code,
            message = message,
            deferredOldErrorCode = oldErr?.first,
            deferredOldErrorMessage = oldErr?.second,
        )
    }

    fun onTick(nowMs: Long, main: MainFilmState): SwapAction = when (phase) {
        SwapPhase.IDLE -> SwapAction.None
        SwapPhase.WARM -> evaluateWarm(nowMs, main)
        SwapPhase.SWAP -> evaluateSwap(nowMs, main)
    }

    /** Called on background (not PiP) or low memory (onTrimMemory): lets go of warm without touching an active swap. */
    fun onDropWarm(): SwapAction {
        if (phase != SwapPhase.WARM) return SwapAction.None
        val oldId = slot?.id
        resetToIdle()
        return if (oldId != null) SwapAction.ReleaseSlot(oldId) else SwapAction.None
    }

    /** Called when the app is really left (onStop outside PiP, screen off, PiP closed): fails a running swap at once. */
    fun onHostStopped(): SwapAction = when (phase) {
        SwapPhase.IDLE -> SwapAction.None
        SwapPhase.WARM -> onDropWarm()
        SwapPhase.SWAP -> {
            val oldId = slot?.id
            val oldErr = deferredOldError
            resetToIdle()
            SwapAction.SwapFailed(
                releaseSlotId = oldId,
                code = SwapPlan.CODE_LEFT_APP,
                message = "Left the app while switching",
                deferredOldErrorCode = oldErr?.first,
                deferredOldErrorMessage = oldErr?.second,
            )
        }
    }

    /** Called on stop / stopForBackground / release: drops warm or active swap silently (no event). */
    fun onCancel(): SwapAction {
        val oldId = slot?.id
        resetToIdle()
        return if (oldId != null) SwapAction.ReleaseSlot(oldId) else SwapAction.None
    }

    /**
     * Called on load(source): cancels any active swap silently and reuses the preloaded source when it matches
     * the address and position.
     */
    fun onLoad(
        url: String,
        startMs: Long,
        hasStartPart: Boolean,
    ): LoadReuseDecision {
        val current = slot
        val cleanUrl = url.trim()
        val targetStartMs = startMs.coerceAtLeast(0L)
        if (current != null &&
            current.url == cleanUrl &&
            current.preloadStarted &&
            !hasStartPart
        ) {
            val covered = current.startMs == targetStartMs || (
                current.tracksSelected &&
                    current.startMs <= targetStartMs &&
                    (current.loadedToEnd || targetStartMs <= current.bufferedEndMs)
                )
            if (covered) {
                resetToIdle()
                return LoadReuseDecision.Reuse(
                    slotId = current.id,
                    preloadedStartMs = current.startMs,
                    tracksSelected = current.tracksSelected,
                    startMs = targetStartMs,
                )
            }
        }
        resetToIdle()
        return if (current != null) LoadReuseDecision.ReleaseAndFresh(current.id) else LoadReuseDecision.Fresh
    }

    private fun evaluateWarm(nowMs: Long, main: MainFilmState): SwapAction {
        val current = slot ?: return SwapAction.None
        if (nowMs - warmTouchedAtMs >= SwapPlan.WARM_IDLE_MS) {
            resetToIdle()
            return SwapAction.ReleaseSlot(current.id)
        }
        if ((!current.preloadStarted || current.pausedForPriority) &&
            !current.loadedToEnd &&
            !current.pausedAtLimit &&
            SwapPlan.canWarmLoadNow(main)
        ) {
            current.preloadStarted = true
            current.pausedForPriority = false
            return SwapAction.ResumePreload(current.id, current.startMs)
        }
        return SwapAction.None
    }

    private fun evaluateSwap(nowMs: Long, main: MainFilmState): SwapAction {
        val current = slot ?: return SwapAction.None
        if (nowMs >= swapDeadlineMs) {
            val oldErr = deferredOldError
            resetToIdle()
            return SwapAction.SwapFailed(
                releaseSlotId = current.id,
                code = "SWAP_TIMEOUT",
                message = "Timed out waiting for the new version",
                deferredOldErrorCode = oldErr?.first,
                deferredOldErrorMessage = oldErr?.second,
            )
        }

        val wantedPlayWhenReady = if (main.hasFilm) !main.isPaused && !main.isEnded else swapAutoplay

        // Nothing on screen right now: take over as soon as the new version has enough buffered.
        if (!main.hasFilm) {
            val ready = (current.tracksSelected && current.bufferedEndMs - current.startMs >= SwapPlan.SWAP_MIN_BUFFER_MS) ||
                current.loadedToEnd
            if (ready) {
                return consumeForTakeOver(
                    current = current,
                    positionMs = current.startMs,
                    playWhenReady = wantedPlayWhenReady,
                    useFallbackStartPart = swapHasStartPart,
                )
            }
            return maybeResumeSwap(current, current.startMs)
        }

        val posMs = main.positionMs.coerceAtLeast(0L)
        val isMoving = main.isPlaying && !main.isPaused && !main.isEnded && !main.isBuffering && !main.isStillOrBroken

        if (isMoving) {
            val aheadGapMs = current.startMs - posMs
            // User seeked backwards far behind our aim point: re-aim.
            if (aheadGapMs > SwapPlan.SWAP_AIM_AHEAD_MS + SwapPlan.SWAP_REAIM_BEHIND_MS) {
                return reaimSwap(current, SwapPlan.aimTargetMs(main, swapFallbackStartMs))
            }
            // Aimed ahead, and the film is not there yet.
            if (aheadGapMs > SwapPlan.SWAP_EARLY_TAKEOVER_MS) return SwapAction.None

            val hereMs = if (posMs - current.startMs <= SwapPlan.SWAP_EXACT_SNAP_MS) current.startMs else posMs
            if (hasEnough(current, hereMs)) {
                val keyMs = keyWorthWaitingFor(current, hereMs)
                if (keyMs == null) return consumeForTakeOver(current, hereMs, wantedPlayWhenReady, useFallbackStartPart = false)
                if (keyMs - posMs <= SwapPlan.SWAP_EARLY_TAKEOVER_MS && hasEnough(current, keyMs)) {
                    return consumeForTakeOver(current, keyMs, wantedPlayWhenReady, useFallbackStartPart = false)
                }
                return maybeResumeSwap(current, hereMs)
            }
            // User seeked far ahead of what is buffered: re-aim instead of downloading minutes of skipped video.
            if (posMs > current.startMs + SwapPlan.SWAP_REAIM_AHEAD_MS && posMs > current.bufferedEndMs) {
                return reaimSwap(current, SwapPlan.aimTargetMs(main, swapFallbackStartMs))
            }
            return maybeResumeSwap(current, hereMs)
        }

        // Old film is paused, buffering/stalled, standing still, broken, or ended: do not wait for it to move.
        if (posMs >= current.startMs) {
            val ready = current.loadedToEnd ||
                (current.tracksSelected && current.bufferedEndMs - posMs >= SwapPlan.SWAP_MIN_BUFFER_MS)
            if (ready) {
                val takeoverPos = if (posMs - current.startMs <= SwapPlan.SWAP_EXACT_SNAP_MS) {
                    current.startMs
                } else {
                    posMs
                }
                return consumeForTakeOver(current, takeoverPos, wantedPlayWhenReady, useFallbackStartPart = false)
            }
            if (posMs > current.startMs + SwapPlan.SWAP_REAIM_AHEAD_MS && posMs > current.bufferedEndMs) {
                return reaimSwap(current, posMs)
            }
            return maybeResumeSwap(current, posMs)
        }

        val aheadGapMs = current.startMs - posMs
        if (aheadGapMs <= SwapPlan.SWAP_MAX_FORWARD_MS) {
            val ready = current.loadedToEnd ||
                (current.tracksSelected && current.bufferedEndMs - current.startMs >= SwapPlan.SWAP_MIN_BUFFER_MS)
            if (ready) {
                return consumeForTakeOver(current, current.startMs, wantedPlayWhenReady, useFallbackStartPart = false)
            }
            return maybeResumeSwap(current, current.startMs)
        }

        // Aimed more than +0.3 s ahead, and the old film stopped moving (paused/stalled/broken): re-aim right here.
        return reaimSwap(current, posMs)
    }

    private fun hasEnough(current: Slot, fromMs: Long): Boolean = current.loadedToEnd ||
        (current.tracksSelected && current.bufferedEndMs - fromMs >= SwapPlan.SWAP_MIN_BUFFER_MS)

    /** The next picture that needs no others, when it is better to let the film go on until there. */
    private fun keyWorthWaitingFor(current: Slot, fromMs: Long): Long? {
        val before = current.keysMs.lastOrNull { it <= fromMs } ?: return null
        val next = current.keysMs.firstOrNull { it > fromMs } ?: return null
        return next.takeUnless { SwapPlan.takesOverHere(fromMs - before, next - fromMs, isTv) }
    }

    private fun canAdoptForSwap(existing: Slot, posMs: Long, isMoving: Boolean): Boolean {
        if (!existing.preloadStarted) return false
        if (existing.startMs <= posMs) {
            return existing.loadedToEnd ||
                existing.bufferedEndMs >= posMs ||
                (existing.tracksSelected && existing.bufferedEndMs >= posMs - SwapPlan.SWAP_CATCH_UP_MS) ||
                (!existing.pausedAtLimit && posMs - existing.startMs <= SwapPlan.SWAP_ADOPT_SLOP_MS)
        }
        val gap = existing.startMs - posMs
        if (gap <= SwapPlan.SWAP_MAX_FORWARD_MS) return true
        return isMoving && gap <= SwapPlan.SWAP_AIM_AHEAD_MS + 1_000L
    }

    private fun maybeResumeSwap(current: Slot, anchorMs: Long): SwapAction {
        if (current.loadedToEnd) return SwapAction.None
        if (!current.preloadStarted || current.pausedForPriority ||
            (current.pausedAtLimit && current.bufferedEndMs < maxOf(anchorMs, current.startMs) + SwapPlan.SWAP_MIN_BUFFER_MS)
        ) {
            current.preloadStarted = true
            current.pausedForPriority = false
            current.pausedAtLimit = false
            return SwapAction.ResumePreload(current.id, current.startMs)
        }
        return SwapAction.None
    }

    private fun reaimSwap(current: Slot, newTargetMs: Long): SwapAction {
        val fresh = newSlot(current.url, newTargetMs.coerceAtLeast(0L), current.fileBytes, current.fileDurationMs, startNow = true)
        slot = fresh
        return SwapAction.StartPreload(
            releaseSlotId = current.id,
            target = fresh.toTarget(),
            startLoadingNow = true,
        )
    }

    private fun consumeForTakeOver(
        current: Slot,
        positionMs: Long,
        playWhenReady: Boolean,
        useFallbackStartPart: Boolean,
    ): SwapAction.TakeOver {
        resetToIdle()
        return SwapAction.TakeOver(
            slotId = current.id,
            positionMs = positionMs,
            preloadedStartMs = current.startMs,
            tracksSelected = current.tracksSelected,
            playWhenReady = playWhenReady,
            useFallbackStartPart = useFallbackStartPart,
        )
    }

    private fun newSlot(
        url: String,
        startMs: Long,
        fileBytes: Long,
        fileDurationMs: Long,
        startNow: Boolean,
    ): Slot = Slot(
        id = nextSlotId++,
        url = url,
        startMs = startMs,
        fileBytes = fileBytes.coerceAtLeast(0L),
        fileDurationMs = fileDurationMs.coerceAtLeast(0L),
        preloadStarted = startNow,
        pausedForPriority = !startNow,
    )

    private fun Slot.toTarget(): PreloadTarget = PreloadTarget(
        slotId = id,
        url = url,
        startMs = startMs,
        fileBytes = fileBytes,
        fileDurationMs = fileDurationMs,
    )

    private fun resetToIdle() {
        phase = SwapPhase.IDLE
        slot = null
        warmTouchedAtMs = 0L
        swapDeadlineMs = 0L
        deferredOldError = null
    }
}
