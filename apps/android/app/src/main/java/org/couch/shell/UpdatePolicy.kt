package org.couch.shell

enum class InstallAction {
    NONE,
    COMMIT_QUIET,
    SCHEDULE_QUIET,
    COMMIT_USER_PROMPT,
}

data class CheckScheduleState(
    val lastGoodCheckMs: Long = 0L,
    val lastAttemptMs: Long = 0L,
    val transientFailures: Int = 0,
)

/**
 * Pure update scheduling, permission-prompt, and quiet-vs-prompted install rules.
 * Kept free of Android framework dependencies so every branch is verified by JVM unit tests.
 */
object UpdatePolicy {

    const val NORMAL_CHECK_INTERVAL_MS = 6L * 60L * 60L * 1000L
    const val OPEN_CHECK_GAP_MS = 10L * 60L * 1000L
    const val TRANSIENT_RETRY_INTERVAL_MS = 15L * 60L * 1000L
    const val MAX_TRANSIENT_RETRIES = 4
    const val DAILY_FALLBACK_INTERVAL_MS = 24L * 60L * 60L * 1000L
    const val WEEK_COOLDOWN_MS = 7L * 24L * 60L * 60L * 1000L
    const val PHONE_QUIET_BG_DELAY_MS = 30L * 60L * 1000L
    const val QUIET_TRANSFER_DEFER_MS = 5L * 60L * 1000L
    const val ANDROID_12_SDK = 31

    fun shouldCheckNow(state: CheckScheduleState, nowMs: Long): Boolean {
        if (state.transientFailures in 1..MAX_TRANSIENT_RETRIES) {
            return nowMs - state.lastAttemptMs >= TRANSIENT_RETRY_INTERVAL_MS
        }
        if (state.transientFailures > MAX_TRANSIENT_RETRIES) {
            return nowMs - state.lastAttemptMs >= DAILY_FALLBACK_INTERVAL_MS
        }
        if (state.lastGoodCheckMs <= 0L) return true
        return nowMs - state.lastGoodCheckMs >= NORMAL_CHECK_INTERVAL_MS
    }

    /**
     * Opening Couch always looks, so a repair reaches a TV the next time somebody sits down for it.
     * Not twice within ten minutes, for somebody who walks in and out.
     */
    fun shouldCheckOnOpen(state: CheckScheduleState, nowMs: Long): Boolean {
        val last = maxOf(state.lastGoodCheckMs, state.lastAttemptMs)
        // A TV that started with the wrong clock can have written down a moment that is still to come.
        return last <= 0L || nowMs < last || nowMs - last >= OPEN_CHECK_GAP_MS
    }

    fun msUntilNextCheck(state: CheckScheduleState, nowMs: Long): Long {
        val targetAt = when {
            state.transientFailures in 1..MAX_TRANSIENT_RETRIES ->
                state.lastAttemptMs + TRANSIENT_RETRY_INTERVAL_MS
            state.transientFailures > MAX_TRANSIENT_RETRIES ->
                state.lastAttemptMs + DAILY_FALLBACK_INTERVAL_MS
            state.lastGoodCheckMs <= 0L ->
                nowMs
            else ->
                state.lastGoodCheckMs + NORMAL_CHECK_INTERVAL_MS
        }
        return (targetAt - nowMs).coerceAtLeast(0L)
    }

    fun onGoodCheck(nowMs: Long): CheckScheduleState =
        CheckScheduleState(lastGoodCheckMs = nowMs, lastAttemptMs = nowMs, transientFailures = 0)

    fun onTransientFailure(state: CheckScheduleState, nowMs: Long): CheckScheduleState =
        state.copy(lastAttemptMs = nowMs, transientFailures = state.transientFailures + 1)

    fun onHardFailure(state: CheckScheduleState, nowMs: Long): CheckScheduleState =
        state.copy(lastAttemptMs = nowMs, transientFailures = MAX_TRANSIENT_RETRIES + 1)

    /**
     * Decides whether to show the one-sentence "allow unknown apps" overlay:
     * - Never when already granted, when no system settings screen could be opened, or during playback.
     * - At the very first start right after the server has answered (before the page gets focus).
     * - After "Later" or returning without granting: only when an update is actually waiting,
     *   at most once a week, never during playback.
     */
    fun shouldShowInstallPermissionPrompt(
        canRequestInstalls: Boolean,
        settingsUnavailable: Boolean,
        isPlaybackActive: Boolean,
        firstStartPromptDone: Boolean,
        isFirstServerReady: Boolean,
        hasWaitingUpdate: Boolean,
        lastPromptMs: Long,
        nowMs: Long,
    ): Boolean {
        if (canRequestInstalls || settingsUnavailable || isPlaybackActive) return false
        if (!firstStartPromptDone) {
            return isFirstServerReady
        }
        if (!hasWaitingUpdate) return false
        return lastPromptMs <= 0L || (nowMs - lastPromptMs) >= WEEK_COOLDOWN_MS
    }

    /**
     * Decides whether a verified staged update should be committed now, scheduled for later
     * (phone Android 12+ quiet install waits 30 minutes in background with nothing loaded and no PiP),
     * or prompted via the system's own dialog (pre-12, or Android 12+ fallback after
     * STATUS_PENDING_USER_ACTION for this specific version).
     *
     * TV keeps its immediate background quiet install unchanged.
     */
    fun decideInstallAction(
        sdkInt: Int,
        inForeground: Boolean,
        isPlaybackActive: Boolean,
        canRequestInstalls: Boolean,
        pendingVersionCode: Long,
        installedVersionCode: Long,
        quietBlockedVersion: Long,
        declinedUntilMs: Long,
        lastUserPromptMs: Long,
        promptedThisLaunch: Boolean,
        nowMs: Long,
    ): InstallAction = decideInstallAction(
        isTv = true,
        sdkInt = sdkInt,
        inForeground = inForeground,
        isPlaybackActive = isPlaybackActive,
        hasLoadedMedia = isPlaybackActive,
        inPictureInPicture = false,
        backgroundDurationMs = 0L,
        canRequestInstalls = canRequestInstalls,
        pendingVersionCode = pendingVersionCode,
        installedVersionCode = installedVersionCode,
        quietBlockedVersion = quietBlockedVersion,
        declinedUntilMs = declinedUntilMs,
        lastUserPromptMs = lastUserPromptMs,
        promptedThisLaunch = promptedThisLaunch,
        nowMs = nowMs,
    )

    @JvmOverloads
    fun decideInstallAction(
        isTv: Boolean,
        sdkInt: Int,
        inForeground: Boolean,
        isPlaybackActive: Boolean,
        hasLoadedMedia: Boolean,
        inPictureInPicture: Boolean,
        backgroundDurationMs: Long,
        canRequestInstalls: Boolean,
        pendingVersionCode: Long,
        installedVersionCode: Long,
        quietBlockedVersion: Long,
        declinedUntilMs: Long,
        lastUserPromptMs: Long,
        promptedThisLaunch: Boolean,
        nowMs: Long,
        hasBlockingTransfer: Boolean = false,
    ): InstallAction {
        if (pendingVersionCode <= installedVersionCode) return InstallAction.NONE
        if (isPlaybackActive || !canRequestInstalls) return InstallAction.NONE

        val canTryQuiet = sdkInt >= ANDROID_12_SDK && pendingVersionCode != quietBlockedVersion
        if (canTryQuiet) {
            if (isTv) {
                return if (!inForeground) InstallAction.COMMIT_QUIET else InstallAction.NONE
            }
            if (inForeground || inPictureInPicture || hasLoadedMedia) return InstallAction.NONE
            if (hasBlockingTransfer) return InstallAction.SCHEDULE_QUIET
            return if (backgroundDurationMs >= PHONE_QUIET_BG_DELAY_MS) {
                InstallAction.COMMIT_QUIET
            } else {
                InstallAction.SCHEDULE_QUIET
            }
        }

        if (!inForeground || inPictureInPicture || promptedThisLaunch) return InstallAction.NONE
        if (nowMs < declinedUntilMs) return InstallAction.NONE
        if (lastUserPromptMs > 0L && (nowMs - lastUserPromptMs) < WEEK_COOLDOWN_MS) {
            return InstallAction.NONE
        }
        return InstallAction.COMMIT_USER_PROMPT
    }

    /** A question was about one version, and so is the week of silence after it: the next version may ask again. */
    fun silenceFor(pendingVersionCode: Long, askedVersionCode: Long, momentMs: Long): Long =
        if (askedVersionCode == pendingVersionCode) momentMs else 0L

    fun remainingPhoneQuietDelayMs(backgroundDurationMs: Long): Long =
        (PHONE_QUIET_BG_DELAY_MS - backgroundDurationMs.coerceAtLeast(0L)).coerceAtLeast(0L)

    /** Wait delay before re-checking phone quiet install: at least 5 min while a transfer holds it back. */
    fun phoneQuietInstallDelayMs(backgroundDurationMs: Long, hasBlockingTransfer: Boolean): Long {
        val base = remainingPhoneQuietDelayMs(backgroundDurationMs)
        return if (hasBlockingTransfer) maxOf(base, QUIET_TRANSFER_DEFER_MS) else base
    }
}
