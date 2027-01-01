package org.couch.shell

import java.net.URI
import java.net.URLDecoder
import java.security.MessageDigest
import java.util.Locale

enum class KeepState(val wire: String) {
    WAITING("waiting"),
    WIFI("wifi"),
    COMING("coming"),
    DONE("done"),
    ADDRESS("address"),
    FULL("full"),
    FAILED("failed");

    companion object {
        fun fromWire(value: String?): KeepState? =
            entries.firstOrNull { it.wire == value }
    }
}

data class PieceRange(
    val start: Long,
    val end: Long,
) {
    val length: Long get() = end - start + 1L
}

data class ContentRange(
    val start: Long,
    val end: Long,
    val total: Long,
) {
    val length: Long get() = end - start + 1L
}

sealed class PieceHeaderVerdict {
    data class Accept(val range: ContentRange, val expectedBytes: Long) : PieceHeaderVerdict()
    data object Retry : PieceHeaderVerdict()
    data object AddressExpired : PieceHeaderVerdict()
    data object SizeMismatch : PieceHeaderVerdict()
}

data class ScheduleCandidate(
    val key: String,
    val state: KeepState,
    val allowMetered: Boolean,
    val bytes: Long,
    val got: Long,
    val nextRetryAtMs: Long,
)

enum class KeepStopReason {
    NONE,
    USER_STOPPED,
    REPLACED,
    HOST_STOPPED,
    METERED,
    OFFLINE,
}

enum class WorkerPhase {
    ASSETS,
    PIECE,
    FINALIZING_BEFORE_COMMIT,
    FINALIZED,
}

sealed class WorkerStopOutcome {
    data object CleanupOwnFiles : WorkerStopOutcome()
    data class TransitionTo(val state: KeepState) : WorkerStopOutcome()
}

enum class VideoPresence {
    PRESENT,
    MISSING,
    UNAVAILABLE,
}

enum class SizeMismatchAction {
    RESTART_FROM_ZERO,
    FAIL,
}

data class PendingTransferJob(
    val exists: Boolean,
    val requireUnmetered: Boolean,
    val userInitiated: Boolean,
) {
    companion object {
        val NONE = PendingTransferJob(exists = false, requireUnmetered = false, userInitiated = false)
    }
}

sealed class TransferJobAction {
    data object KeepAsIs : TransferJobAction()
    data object Cancel : TransferJobAction()
    data class Schedule(val requireUnmetered: Boolean, val userInitiated: Boolean) : TransferJobAction()
}

sealed class LoopExitJobAction {
    data class FinishHost(val reschedule: Boolean) : LoopExitJobAction()
    data class FinishAndSchedule(val requireUnmetered: Boolean, val userInitiated: Boolean) : LoopExitJobAction()
}

sealed class ServiceStartAction {
    data class AttachNew(val hostId: Long) : ServiceStartAction()
    data object WakeExisting : ServiceStartAction()
}

/**
 * Pure-Kotlin rules for keeping films and episodes on the phone.
 * Zero Android or org.json imports so every rule is verified by plain JVM unit tests.
 */
object KeepPlan {

    private const val MB = 1024L * 1024L

    /** Each film is fetched sequentially in 32 MiB byte-range pieces. */
    const val PIECE_BYTES = 32L * MB

    /** At most two transfers run at the same time. */
    const val MAX_CONCURRENT = 2

    /** Never fill the phone: always leave at least 1 GiB free. */
    const val MIN_FREE_BYTES = 1024L * MB

    /** Progress events while downloading are emitted at most twice per second. */
    const val EVENT_THROTTLE_MS = 500L

    /** Each picture or subtitle asset is tried at most 3 times; missing assets never stop the film. */
    const val ASSET_MAX_ATTEMPTS = 3

    /** First-page wait budget before falling back to the cached offline page copy. */
    const val OFFLINE_FIRST_PAGE_TIMEOUT_MS = 4_000L

    /** Retry backoff schedule while there is a connection: 2 s, 5 s, 15 s, 60 s, then every 5 min. */
    val RETRY_DELAYS_MS = longArrayOf(
        2_000L,
        5_000L,
        15_000L,
        60_000L,
        300_000L,
    )

    val SAFE_VIDEO_EXTENSIONS = setOf("mkv", "mp4", "webm", "ts", "m4v", "mov", "avi")
    val SAFE_IMAGE_EXTENSIONS = setOf("jpg", "png", "webp")
    val SAFE_SUBTITLE_EXTENSIONS = setOf("vtt", "srt", "ass")

    private const val MAX_ALBUM_BASE_CHARS = 120
    private val FORBIDDEN_FILENAME_CHARS = setOf('/', '\\', ':', '*', '?', '"', '<', '>', '|')
    private val RESERVED_FAT_NAMES = setOf(
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    )
    private val EPISODE_KEY_REGEX = Regex("^.+:(\\d+):(\\d+)$")
    private val EPISODE_LINE_REGEX = Regex("(?i)\\bS(\\d+)\\s*E(\\d+)\\b")
    private val YEAR_REGEX = Regex("(?<!\\d)(19\\d\\d|20\\d\\d)(?!\\d)")
    private val CONTENT_RANGE_REGEX = Regex("(?i)^bytes\\s+(\\d+)-(\\d+)/(\\d+)$")
    private val CONTENT_RANGE_UNSAT_REGEX = Regex("(?i)^bytes\\s+\\*/(\\d+)$")
    private val VALID_KEPT_NAME_REGEX = Regex("^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$")
    private val HEADER_NAME_REGEX = Regex("^[A-Za-z0-9!#$%&'*+.^_`|~-]{1,64}$")
    private val FORBIDDEN_CUSTOM_HEADERS = setOf(
        "host", "content-length", "range", "transfer-encoding", "connection", "accept-encoding",
    )

    /**
     * Valid state transitions for a kept item.
     * `DONE` is terminal (a finished file is never re-downloaded unless replaced with a different file id).
     */
    fun canTransition(from: KeepState, to: KeepState): Boolean {
        if (from == to) return true
        return when (from) {
            KeepState.WAITING -> to == KeepState.COMING ||
                to == KeepState.WIFI ||
                to == KeepState.FULL ||
                to == KeepState.ADDRESS ||
                to == KeepState.FAILED
            KeepState.WIFI -> to == KeepState.WAITING ||
                to == KeepState.FULL ||
                to == KeepState.FAILED
            KeepState.COMING -> to == KeepState.DONE ||
                to == KeepState.WAITING ||
                to == KeepState.WIFI ||
                to == KeepState.ADDRESS ||
                to == KeepState.FULL ||
                to == KeepState.FAILED
            KeepState.ADDRESS -> to == KeepState.WAITING ||
                to == KeepState.WIFI ||
                to == KeepState.FULL
            KeepState.FULL -> to == KeepState.WAITING ||
                to == KeepState.WIFI
            KeepState.FAILED -> to == KeepState.WAITING ||
                to == KeepState.WIFI ||
                to == KeepState.FULL
            KeepState.DONE -> false
        }
    }

    /** Initial state for a freshly queued (or re-queued) transfer before a worker picks it up. */
    fun initialQueuedState(
        isOnline: Boolean,
        isUnmetered: Boolean,
        allowMetered: Boolean,
        freeBytes: Long,
        remainingBytes: Long,
    ): KeepState {
        if (!hasRoomFor(freeBytes, remainingBytes)) return KeepState.FULL
        if (isOnline && shouldWaitForWifi(isUnmetered, allowMetered)) return KeepState.WIFI
        return KeepState.WAITING
    }

    /** Over mobile data (metered), nothing downloads by itself unless `keepNow` allowed it. */
    fun shouldWaitForWifi(isUnmetered: Boolean, allowMetered: Boolean): Boolean =
        !isUnmetered && !allowMetered

    /**
     * Only `NET_CAPABILITY_NOT_METERED` counts as Wi-Fi everywhere so NetworkMonitor and JobScheduler agree.
     * `TEMPORARILY_NOT_METERED` alone stays metered.
     */
    @JvmOverloads
    fun classifyNetwork(
        hasInternet: Boolean,
        isCaptivePortal: Boolean,
        hasNotMetered: Boolean,
        @Suppress("UNUSED_PARAMETER") hasTemporarilyNotMetered: Boolean = false,
    ): Pair<Boolean, Boolean> {
        val online = hasInternet && !isCaptivePortal
        return online to (online && hasNotMetered)
    }

    /** Before the first byte is on disk, the server's Content-Range total counts instead of metadata `bytes`. */
    fun effectiveKnownTotalBytes(recordBytes: Long, got: Long, hasPartialFile: Boolean): Long =
        if (got == 0L && !hasPartialFile) 0L else recordBytes

    /** Re-check free space whenever the total size is first learned or differs from what was queued. */
    fun shouldRecheckRoom(recordBytes: Long, serverTotalBytes: Long, got: Long, hasPartialFile: Boolean): Boolean =
        (got == 0L && !hasPartialFile) || recordBytes <= 0L || serverTotalBytes != recordBytes

    /** Once bytes are on disk, a changed size means another file: start from nothing once, then fail. */
    fun decideSizeMismatch(sizeResets: Int): SizeMismatchAction =
        if (sizeResets <= 0) SizeMismatchAction.RESTART_FROM_ZERO else SizeMismatchAction.FAIL

    /** A worker may write to a record only while it is still the active, unstopped worker for that key and file. */
    fun canWorkerWriteRecord(
        isCurrentWorkerForKey: Boolean,
        workerStopped: Boolean,
        workerFile: String,
        recordFile: String?,
    ): Boolean = isCurrentWorkerForKey && !workerStopped && recordFile != null && recordFile == workerFile

    /** Live byte progress belongs to a record only while the worker is unstopped and still owns that file. */
    fun canReportWorkerLiveGot(
        isCurrentWorkerForKey: Boolean,
        workerStopped: Boolean,
        workerFile: String,
        recordFile: String?,
    ): Boolean = canWorkerWriteRecord(isCurrentWorkerForKey, workerStopped, workerFile, recordFile)

    /** Never downgrade a terminal stop (`USER_STOPPED`/`REPLACED`) to a transient pause (`OFFLINE`/`METERED`/`HOST_STOPPED`). */
    fun mergeStopReason(current: KeepStopReason, incoming: KeepStopReason): KeepStopReason {
        if (current == KeepStopReason.USER_STOPPED || current == KeepStopReason.REPLACED) {
            return current
        }
        return incoming
    }

    /**
     * Single rule for a worker stopping at any moment:
     * - `USER_STOPPED` / `REPLACED`: record was already removed or replaced; worker cleans up its own files.
     * - `FINALIZED` with any transient stop: the file is already verified and finalized on disk -> `DONE`.
     * - Earlier phase with any transient stop: move to `WIFI` or `WAITING` so something always picks it up (never stuck in `COMING`).
     */
    fun resolveWorkerStop(
        phase: WorkerPhase,
        reason: KeepStopReason,
        isOnline: Boolean,
        isUnmetered: Boolean,
        allowMetered: Boolean,
    ): WorkerStopOutcome {
        if (reason == KeepStopReason.USER_STOPPED || reason == KeepStopReason.REPLACED) {
            return WorkerStopOutcome.CleanupOwnFiles
        }
        if (phase == WorkerPhase.FINALIZED) {
            return WorkerStopOutcome.TransitionTo(KeepState.DONE)
        }
        val nextState = when (reason) {
            KeepStopReason.METERED ->
                if (allowMetered) KeepState.WAITING else KeepState.WIFI
            KeepStopReason.OFFLINE, KeepStopReason.HOST_STOPPED, KeepStopReason.NONE ->
                if (isOnline && shouldWaitForWifi(isUnmetered, allowMetered)) KeepState.WIFI else KeepState.WAITING
            KeepStopReason.USER_STOPPED, KeepStopReason.REPLACED -> error("unreachable")
        }
        return WorkerStopOutcome.TransitionTo(nextState)
    }

    /** Only a confirmed `MISSING` file removes a kept entry; transiently `UNAVAILABLE` storage stays in the list. */
    fun shouldPruneVideo(presence: VideoPresence): Boolean = presence == VideoPresence.MISSING

    /** Classifies MediaStore probe results into `PRESENT`, `MISSING` (confirmed gone), or `UNAVAILABLE` (transient). */
    fun classifyMediaStorePresence(
        storageMounted: Boolean,
        cursorAvailable: Boolean,
        hasRow: Boolean,
        isDone: Boolean,
        isPending: Boolean,
        isTrashed: Boolean,
        pfdAvailable: Boolean,
        statSize: Long,
        fileNotFound: Boolean,
        ioOrRemoteError: Boolean,
    ): VideoPresence {
        if (!storageMounted) return VideoPresence.UNAVAILABLE
        if (fileNotFound) return VideoPresence.MISSING
        if (ioOrRemoteError) return VideoPresence.UNAVAILABLE
        if (!cursorAvailable) return VideoPresence.UNAVAILABLE
        if (!hasRow) return VideoPresence.MISSING
        if (isDone && isPending) return VideoPresence.MISSING
        if (isTrashed) return VideoPresence.MISSING
        if (!pfdAvailable) return VideoPresence.UNAVAILABLE
        if (isDone && statSize == 0L) return VideoPresence.MISSING
        return VideoPresence.PRESENT
    }

    /** Finalization requires a readable file whose reported length matches `expectedBytes` exactly. */
    fun isFinalizedLengthValid(actualBytes: Long?, expectedBytes: Long): Boolean =
        actualBytes != null && expectedBytes > 0L && actualBytes == expectedBytes

    /**
     * Quiet app updates wait while something is coming in or could come in right now on this connection.
     * Items that only wait for Wi-Fi (or wait offline) do not hold an update back.
     */
    fun hasTransferBlockingQuietUpdate(
        items: List<ScheduleCandidate>,
        hasActiveWorkers: Boolean,
        isOnline: Boolean,
        isUnmetered: Boolean,
    ): Boolean {
        if (hasActiveWorkers) return true
        for (item in items) {
            if (item.state == KeepState.COMING) return true
            if ((item.state == KeepState.WAITING || item.state == KeepState.WIFI) &&
                isOnline &&
                !shouldWaitForWifi(isUnmetered, item.allowMetered)
            ) {
                return true
            }
        }
        return false
    }

    /**
     * Decides how Android 14+ JobScheduler should be updated without dropping user-initiated standing.
     * A pending job with the same network need is never replaced from the background.
     */
    fun planTransferJob(
        hasAnyQueued: Boolean,
        requireUnmetered: Boolean,
        hostRunning: Boolean,
        runningJobRequiresUnmetered: Boolean?,
        pendingJob: PendingTransferJob,
        userInitiated: Boolean,
    ): TransferJobAction {
        if (!hasAnyQueued) {
            return if (hostRunning) TransferJobAction.KeepAsIs else TransferJobAction.Cancel
        }
        if (hostRunning) {
            return if (runningJobRequiresUnmetered == true && !requireUnmetered) {
                TransferJobAction.Schedule(requireUnmetered = false, userInitiated = userInitiated)
            } else {
                TransferJobAction.KeepAsIs
            }
        }
        if (pendingJob.exists && pendingJob.requireUnmetered == requireUnmetered && !userInitiated) {
            return TransferJobAction.KeepAsIs
        }
        return TransferJobAction.Schedule(requireUnmetered = requireUnmetered, userInitiated = userInitiated)
    }

    /** Never overwrite an existing pending UDT job of the same need with a regular non-UDT job if UDT scheduling fails. */
    fun shouldFallbackToNonUdtSchedule(
        requireUnmetered: Boolean,
        pendingJob: PendingTransferJob,
    ): Boolean = !(pendingJob.exists && pendingJob.userInitiated && pendingJob.requireUnmetered == requireUnmetered)

    /**
     * Decides how `runTransferLoop` finishes its host on exit so a UDT job keeps its standing across breaks:
     * - If remaining work needs the same network constraint, call `finishHost(reschedule = true)`.
     * - Only finish without rescheduling and call `schedule` when the constraint actually changed.
     * - Never reschedule or overwrite if a newer host or schedule has already taken over.
     */
    fun planLoopExitJob(
        hasRemainingWork: Boolean,
        requireUnmetered: Boolean,
        finishedHostRequiresUnmetered: Boolean?,
        newerHostOrScheduleActive: Boolean,
        userInitiated: Boolean,
    ): LoopExitJobAction {
        if (newerHostOrScheduleActive || !hasRemainingWork) {
            return LoopExitJobAction.FinishHost(reschedule = false)
        }
        if (finishedHostRequiresUnmetered == requireUnmetered) {
            return LoopExitJobAction.FinishHost(reschedule = true)
        }
        return LoopExitJobAction.FinishAndSchedule(
            requireUnmetered = requireUnmetered,
            userInitiated = userInitiated,
        )
    }

    /** Retry wait duration after `consecutiveFailures` (1-based: 1 -> 2 s, 2 -> 5 s, 3 -> 15 s, 4 -> 60 s, 5+ -> 5 min). */
    fun retryDelayMs(consecutiveFailures: Int): Long {
        if (consecutiveFailures <= 1) return RETRY_DELAYS_MS[0]
        val idx = (consecutiveFailures - 1).coerceAtMost(RETRY_DELAYS_MS.lastIndex)
        return RETRY_DELAYS_MS[idx]
    }

    /**
     * Checks whether saving `remainingBytes` (plus bytes already reserved by other running downloads)
     * still leaves at least `MIN_FREE_BYTES` (1 GiB) free on the phone.
     * When `remainingBytes <= 0` (size not known yet), requires room for at least one 32 MiB piece.
     */
    fun hasRoomFor(
        freeBytes: Long,
        remainingBytes: Long,
        reservedByOtherActive: Long = 0L,
    ): Boolean {
        if (freeBytes < MIN_FREE_BYTES) return false
        val budget = freeBytes - MIN_FREE_BYTES
        val needed = if (remainingBytes > 0L) remainingBytes else PIECE_BYTES
        val reserved = reservedByOtherActive.coerceAtLeast(0L)
        if (reserved > budget) return false
        return needed <= budget - reserved
    }

    /**
     * Computes the next 32 MiB piece range starting at `got`.
     * Returns null if `totalBytes > 0` and `got >= totalBytes` (download is complete).
     */
    fun nextPiece(got: Long, totalBytes: Long): PieceRange? {
        val start = got.coerceAtLeast(0L)
        if (totalBytes > 0L) {
            if (start >= totalBytes) return null
            val end = minOf(start + PIECE_BYTES - 1L, totalBytes - 1L)
            return PieceRange(start, end)
        }
        return PieceRange(start, start + PIECE_BYTES - 1L)
    }

    /** Parses a strict `Content-Range: bytes a-b/total` header; returns null if malformed or `*`. */
    fun parseContentRange(header: String?): ContentRange? {
        val raw = header?.trim() ?: return null
        val match = CONTENT_RANGE_REGEX.matchEntire(raw) ?: return null
        val start = match.groupValues[1].toLongOrNull() ?: return null
        val end = match.groupValues[2].toLongOrNull() ?: return null
        val total = match.groupValues[3].toLongOrNull() ?: return null
        if (start < 0L || end < start || total <= end) return null
        return ContentRange(start, end, total)
    }

    /** Parses the total size from a 416 unsatisfiable Content-Range header, or null if absent/malformed. */
    fun parseUnsatisfiableTotal(header: String?): Long? {
        val raw = header?.trim() ?: return null
        val match = CONTENT_RANGE_UNSAT_REGEX.matchEntire(raw) ?: return null
        return match.groupValues[1].toLongOrNull()
    }

    /**
     * Validates an HTTP response header for a requested 32 MiB piece.
     * Only HTTP 206 with the exact expected `Content-Range` (and matching total size & `Content-Length`) is accepted.
     */
    fun checkPieceHeader(
        statusCode: Int,
        contentRangeHeader: String?,
        contentLengthHeader: Long?,
        requested: PieceRange,
        knownTotalBytes: Long,
    ): PieceHeaderVerdict {
        when (statusCode) {
            401, 403, 404, 410, 451 -> return PieceHeaderVerdict.AddressExpired
            416 -> {
                val unsatTotal = parseUnsatisfiableTotal(contentRangeHeader)
                return if (knownTotalBytes > 0L && unsatTotal != null && unsatTotal != knownTotalBytes) {
                    PieceHeaderVerdict.SizeMismatch
                } else {
                    PieceHeaderVerdict.Retry
                }
            }
            206 -> {
                val cr = parseContentRange(contentRangeHeader) ?: return PieceHeaderVerdict.Retry
                if (cr.start != requested.start) return PieceHeaderVerdict.Retry
                if (knownTotalBytes > 0L) {
                    if (cr.total != knownTotalBytes) return PieceHeaderVerdict.SizeMismatch
                    if (cr.end != requested.end) return PieceHeaderVerdict.Retry
                } else {
                    val expectedEnd = minOf(requested.end, cr.total - 1L)
                    if (cr.end != expectedEnd) return PieceHeaderVerdict.Retry
                }
                val expectedBytes = cr.length
                if (contentLengthHeader != null && contentLengthHeader != expectedBytes) {
                    return PieceHeaderVerdict.Retry
                }
                return PieceHeaderVerdict.Accept(cr, expectedBytes)
            }
            else -> return PieceHeaderVerdict.Retry
        }
    }

    /** A piece counts only when every requested byte arrived and the response ended right there. */
    fun isPieceBodyValid(expectedBytes: Long, bytesRead: Long, reachedEof: Boolean): Boolean =
        expectedBytes > 0L && bytesRead == expectedBytes && reachedEof

    /**
     * Selects up to `MAX_CONCURRENT` waiting items that may start right now.
     * Respects network rules (unmetered unless `allowMetered`), retry schedule, and remaining space.
     */
    fun selectToStart(
        items: List<ScheduleCandidate>,
        nowMs: Long,
        isOnline: Boolean,
        isUnmetered: Boolean,
        freeBytes: Long,
    ): List<String> {
        if (!isOnline) return emptyList()
        var activeCount = 0
        var reservedBytes = 0L
        for (item in items) {
            if (item.state == KeepState.COMING) {
                activeCount++
                val rem = if (item.bytes > 0L) (item.bytes - item.got).coerceAtLeast(0L) else PIECE_BYTES
                reservedBytes = safeAdd(reservedBytes, rem)
            }
        }
        val availableSlots = (MAX_CONCURRENT - activeCount).coerceAtLeast(0)
        if (availableSlots == 0) return emptyList()

        val chosen = ArrayList<String>(availableSlots)
        for (item in items) {
            if (chosen.size >= availableSlots) break
            if (item.state != KeepState.WAITING) continue
            if (shouldWaitForWifi(isUnmetered, item.allowMetered)) continue
            if (item.nextRetryAtMs > nowMs) continue
            val rem = if (item.bytes > 0L) (item.bytes - item.got).coerceAtLeast(0L) else PIECE_BYTES
            if (!hasRoomFor(freeBytes, rem, reservedBytes)) continue
            chosen.add(item.key)
            reservedBytes = safeAdd(reservedBytes, rem)
        }
        return chosen
    }

    /** Earliest retry timestamp among runnable waiting items, or null if none are waiting on a timer. */
    fun nextRetryWakeupMs(
        items: List<ScheduleCandidate>,
        isOnline: Boolean,
        isUnmetered: Boolean,
    ): Long? {
        if (!isOnline) return null
        var earliest: Long? = null
        for (item in items) {
            if (item.state != KeepState.WAITING) continue
            if (shouldWaitForWifi(isUnmetered, item.allowMetered)) continue
            if (item.nextRetryAtMs <= 0L) continue
            if (earliest == null || item.nextRetryAtMs < earliest) {
                earliest = item.nextRetryAtMs
            }
        }
        return earliest
    }

    private fun safeAdd(a: Long, b: Long): Long {
        val sum = a + b
        return if (sum < 0L) Long.MAX_VALUE else sum
    }

    // -------------------------------------------------------------------------
    // URL & header security rules
    // -------------------------------------------------------------------------

    fun originOf(rawUrl: String?): String? {
        val trimmed = rawUrl?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        return try {
            val uri = URI(trimmed)
            val scheme = uri.scheme?.lowercase(Locale.US) ?: return null
            if (scheme != "http" && scheme != "https") return null
            val host = uri.host?.lowercase(Locale.US) ?: return null
            if (!ShellConfig.isValidHost(host)) return null
            val effectivePort = effectivePort(scheme, uri.port)
            val defaultPort = if (scheme == "https") 443 else 80
            if (effectivePort == defaultPort) "$scheme://$host" else "$scheme://$host:$effectivePort"
        } catch (_: Exception) {
            null
        }
    }

    fun isSameOrigin(urlA: String?, urlB: String?): Boolean {
        val oa = originOf(urlA) ?: return false
        val ob = originOf(urlB) ?: return false
        return oa == ob
    }

    /**
     * `keep` takes only `https` addresses, and `http` ones ONLY for the server the app itself is set to.
     * Also enforces the same check on every redirect hop.
     */
    fun isAllowedKeepUrl(candidateUrl: String?, serverBaseUrl: String?): Boolean {
        val trimmed = candidateUrl?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.any { it == '\r' || it == '\n' }) return false
        return try {
            val uri = URI(trimmed)
            val scheme = uri.scheme?.lowercase(Locale.US) ?: return false
            val host = uri.host?.lowercase(Locale.US) ?: return false
            if (!ShellConfig.isValidHost(host)) return false
            when (scheme) {
                "https" -> true
                "http" -> !serverBaseUrl.isNullOrBlank() && isSameOrigin(trimmed, serverBaseUrl)
                else -> false
            }
        } catch (_: Exception) {
            false
        }
    }

    /** Resolves a possibly server-relative asset URL (`/api/...`) against `serverBaseUrl` and validates it. */
    fun resolveAssetUrl(rawUrl: String?, serverBaseUrl: String?): String? {
        val trimmed = rawUrl?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        val resolved = if (trimmed.startsWith("/") && !trimmed.startsWith("//")) {
            val base = serverBaseUrl?.trim()?.trimEnd('/') ?: return null
            if (base.isEmpty()) return null
            "$base$trimmed"
        } else {
            trimmed
        }
        return if (isAllowedKeepUrl(resolved, serverBaseUrl)) resolved else null
    }

    /** Custom `headers` (for subtitle downloads) go along ONLY to the server the app itself is set to. */
    fun shouldSendHeaders(targetUrl: String?, serverBaseUrl: String?): Boolean =
        !targetUrl.isNullOrBlank() && !serverBaseUrl.isNullOrBlank() && isSameOrigin(targetUrl, serverBaseUrl)

    /** Filters custom headers to safe HTTP names/values without CR/LF injection or transport headers. */
    fun filterSafeHeaders(rawHeaders: Map<String, String>): Map<String, String> {
        if (rawHeaders.isEmpty()) return emptyMap()
        val out = LinkedHashMap<String, String>()
        for ((k, v) in rawHeaders) {
            val name = k.trim()
            if (!HEADER_NAME_REGEX.matches(name)) continue
            if (name.lowercase(Locale.US) in FORBIDDEN_CUSTOM_HEADERS) continue
            if (v.any { it == '\r' || it == '\n' || it == '\u0000' }) continue
            out[name] = v.trim()
        }
        return out
    }

    private fun effectivePort(scheme: String, port: Int): Int =
        if (port > 0) port else if (scheme == "https") 443 else 80

    // -------------------------------------------------------------------------
    // Album file names & container/asset extension detection
    // -------------------------------------------------------------------------

    /**
     * Builds the album file name in `Movies/Couch`:
     *   - Episode: `"Title S3 E22.mkv"`
     *   - Film:    `"Title (1994).mp4"`
     * Characters no file system takes (`/ \ : * ? " < > |` and control chars) are left out.
     */
    fun buildAlbumFileName(
        key: String,
        title: String?,
        line: String?,
        yearFromInfo: Int?,
        extension: String,
    ): String {
        val cleanExt = extension.trim().lowercase(Locale.US).takeIf { it in SAFE_VIDEO_EXTENSIONS } ?: "mkv"
        val rawTitle = sanitizeAlbumBase(title.orEmpty())
        val epMatch = EPISODE_KEY_REGEX.matchEntire(key.trim()) ?: EPISODE_LINE_REGEX.find(line.orEmpty())
        val base = if (epMatch != null) {
            val season = epMatch.groupValues[1].toIntOrNull() ?: 0
            val episode = epMatch.groupValues[2].toIntOrNull() ?: 0
            val tag = "S$season E$episode"
            val t = rawTitle.ifEmpty { "Couch" }
            if (t.endsWith(tag, ignoreCase = true)) t else "$t $tag"
        } else {
            val year = yearFromInfo?.takeIf { it in 1888..2199 }
                ?: YEAR_REGEX.find(line.orEmpty())?.groupValues?.getOrNull(1)?.toIntOrNull()
            val t = rawTitle.ifEmpty { "Couch" }
            if (year != null && !t.contains("($year)")) "$t ($year)" else t
        }
        val finalBase = sanitizeAlbumBase(base).ifEmpty { "Couch" }
        return "$finalBase.$cleanExt"
    }

    /** Leaves out characters no file system accepts while keeping spaces and parentheses like `(1994)`. */
    fun sanitizeAlbumBase(raw: String): String {
        val sb = StringBuilder(raw.length)
        for (ch in raw) {
            if (ch.code < 0x20 || ch.code == 0x7F || ch in FORBIDDEN_FILENAME_CHARS) continue
            sb.append(ch)
        }
        var cleaned = sb.toString()
            .replace(Regex("\\s+"), " ")
            .replace(Regex("\\.{2,}"), ".")
            .trim { it == ' ' || it == '.' }
            .take(MAX_ALBUM_BASE_CHARS)
            .trim { it == ' ' || it == '.' }
        if (cleaned.uppercase(Locale.US) in RESERVED_FAT_NAMES) {
            cleaned = "${cleaned}_"
        }
        return cleaned
    }

    /**
     * Determines video container extension:
     * 1. Server `Content-Disposition` filename
     * 2. Server `Content-Type` header (specific video MIME types only)
     * 3. First bytes (magic bytes: EBML MKV/WebM, ISO BMFF MP4/MOV, RIFF AVI, MPEG-TS)
     * 4. URL path extension
     * 5. Fallback `"mkv"`
     */
    fun detectVideoExtension(
        contentDisposition: String?,
        contentType: String?,
        firstBytes: ByteArray?,
        urlPath: String?,
    ): String {
        extensionFromDisposition(contentDisposition)?.let { return it }
        extensionFromVideoContentType(contentType)?.let { return it }
        if (firstBytes != null && firstBytes.isNotEmpty()) {
            detectVideoExtensionFromBytes(firstBytes)?.let { return it }
        }
        extensionFromPath(urlPath, SAFE_VIDEO_EXTENSIONS)?.let { return it }
        return "mkv"
    }

    fun detectVideoExtensionFromBytes(bytes: ByteArray): String? {
        if (bytes.size >= 4) {
            // EBML header: 0x1A 0x45 0xDF 0xA3 -> Matroska (.mkv) or WebM (.webm)
            if (bytes[0] == 0x1A.toByte() &&
                bytes[1] == 0x45.toByte() &&
                bytes[2] == 0xDF.toByte() &&
                bytes[3] == 0xA3.toByte()
            ) {
                val headLen = minOf(bytes.size, 64)
                val ascii = String(bytes, 0, headLen, Charsets.ISO_8859_1).lowercase(Locale.US)
                return if (ascii.contains("webm")) "webm" else "mkv"
            }
        }
        if (bytes.size >= 12) {
            // ISO BMFF: bytes[4..7] == "ftyp"
            if (bytes[4] == 'f'.code.toByte() &&
                bytes[5] == 't'.code.toByte() &&
                bytes[6] == 'y'.code.toByte() &&
                bytes[7] == 'p'.code.toByte()
            ) {
                val brand = String(bytes, 8, 4, Charsets.ISO_8859_1)
                return if (brand == "qt  ") "mov" else "mp4"
            }
            // RIFF .... AVI
            if (bytes[0] == 'R'.code.toByte() &&
                bytes[1] == 'I'.code.toByte() &&
                bytes[2] == 'F'.code.toByte() &&
                bytes[3] == 'F'.code.toByte() &&
                bytes[8] == 'A'.code.toByte() &&
                bytes[9] == 'V'.code.toByte() &&
                bytes[10] == 'I'.code.toByte() &&
                bytes[11] == ' '.code.toByte()
            ) {
                return "avi"
            }
        }
        // MPEG-TS (188-byte packets starting with 0x47)
        if (bytes.size >= 189 && bytes[0] == 0x47.toByte() && bytes[188] == 0x47.toByte()) {
            if (bytes.size < 377 || bytes[376] == 0x47.toByte()) return "ts"
        }
        // BDAV M2TS (192-byte packets with 4-byte timestamp before 0x47)
        if (bytes.size >= 197 && bytes[4] == 0x47.toByte() && bytes[196] == 0x47.toByte()) {
            if (bytes.size < 389 || bytes[388] == 0x47.toByte()) return "ts"
        }
        return null
    }

    fun extensionFromDisposition(header: String?): String? {
        if (header.isNullOrBlank()) return null
        val starMatch = Regex("""filename\*\s*=\s*(?:[^']*')?[^']*'([^;\s]+)""", RegexOption.IGNORE_CASE)
            .find(header)
        if (starMatch != null) {
            val decoded = try {
                URLDecoder.decode(starMatch.groupValues[1], "UTF-8")
            } catch (_: Exception) {
                starMatch.groupValues[1]
            }
            extensionFromPath(decoded, SAFE_VIDEO_EXTENSIONS)?.let { return it }
        }
        val plainMatch = Regex("""filename\s*=\s*"?([^";\r\n]+)"?""", RegexOption.IGNORE_CASE)
            .find(header)
        if (plainMatch != null) {
            extensionFromPath(plainMatch.groupValues[1].trim(), SAFE_VIDEO_EXTENSIONS)?.let { return it }
        }
        return null
    }

    fun extensionFromVideoContentType(contentType: String?): String? {
        val mime = contentType?.substringBefore(';')?.trim()?.lowercase(Locale.US) ?: return null
        return when (mime) {
            "video/x-matroska", "audio/x-matroska", "application/x-matroska" -> "mkv"
            "video/mp4", "video/x-m4v" -> "mp4"
            "video/webm" -> "webm"
            "video/mp2t" -> "ts"
            "video/quicktime" -> "mov"
            "video/x-msvideo" -> "avi"
            else -> null
        }
    }

    fun mimeForVideoExtension(ext: String): String = when (ext.lowercase(Locale.US)) {
        "mkv" -> "video/x-matroska"
        "mp4", "m4v" -> "video/mp4"
        "webm" -> "video/webm"
        "ts" -> "video/mp2t"
        "mov" -> "video/quicktime"
        "avi" -> "video/x-msvideo"
        else -> "video/x-matroska"
    }

    fun extensionFromPath(path: String?, allowed: Set<String>): String? {
        if (path.isNullOrBlank()) return null
        val clean = path.substringBefore('?').substringBefore('#')
        val lastSegment = clean.substringAfterLast('/').substringAfterLast('\\')
        val dot = lastSegment.lastIndexOf('.')
        if (dot <= 0 || dot >= lastSegment.length - 1) return null
        val ext = lastSegment.substring(dot + 1).lowercase(Locale.US)
        return if (ext in allowed) ext else null
    }

    // -------------------------------------------------------------------------
    // Local `/kept/<name>` asset naming & sniffing
    // -------------------------------------------------------------------------

    /** Stable, collision-free flat filename prefix for a kept key (only `[a-zA-Z0-9_-]`). */
    fun assetBaseName(key: String): String {
        val sb = StringBuilder(48)
        for (ch in key) {
            if (sb.length >= 40) break
            when {
                ch in 'a'..'z' || ch in 'A'..'Z' || ch in '0'..'9' || ch == '-' || ch == '_' -> sb.append(ch)
                else -> sb.append('_')
            }
        }
        val prefix = sb.toString().trim('_').ifEmpty { "k" }
        val hash = sha256Hex(key.toByteArray(Charsets.UTF_8)).substring(0, 8)
        return "$prefix-$hash"
    }

    /** Strict single-name check for `/kept/<name>`: never a path, never `..`, never percent-encoded. */
    fun isValidKeptName(name: String?): Boolean {
        if (name.isNullOrEmpty()) return false
        if (name.contains("..")) return false
        return VALID_KEPT_NAME_REGEX.matches(name)
    }

    fun safeLangToken(language: String?): String {
        val cleaned = language.orEmpty().lowercase(Locale.US).filter { it in 'a'..'z' || it in '0'..'9' || it == '-' }
            .trim('-')
            .take(12)
        return cleaned.ifEmpty { "sub" }
    }

    fun detectImageExtension(contentType: String?, firstBytes: ByteArray?, urlPath: String?): String {
        val mime = contentType?.substringBefore(';')?.trim()?.lowercase(Locale.US)
        when (mime) {
            "image/jpeg", "image/jpg" -> return "jpg"
            "image/png" -> return "png"
            "image/webp" -> return "webp"
        }
        if (firstBytes != null) {
            if (firstBytes.size >= 3 &&
                firstBytes[0] == 0xFF.toByte() &&
                firstBytes[1] == 0xD8.toByte() &&
                firstBytes[2] == 0xFF.toByte()
            ) return "jpg"
            if (firstBytes.size >= 4 &&
                firstBytes[0] == 0x89.toByte() &&
                firstBytes[1] == 0x50.toByte() &&
                firstBytes[2] == 0x4E.toByte() &&
                firstBytes[3] == 0x47.toByte()
            ) return "png"
            if (firstBytes.size >= 12 &&
                String(firstBytes, 0, 4, Charsets.ISO_8859_1) == "RIFF" &&
                String(firstBytes, 8, 4, Charsets.ISO_8859_1) == "WEBP"
            ) return "webp"
        }
        return extensionFromPath(urlPath, SAFE_IMAGE_EXTENSIONS) ?: "jpg"
    }

    fun detectSubtitleExtension(contentType: String?, firstBytes: ByteArray?, urlPath: String?): String {
        val mime = contentType?.substringBefore(';')?.trim()?.lowercase(Locale.US)
        when (mime) {
            "text/vtt" -> return "vtt"
            "application/x-subrip", "text/srt" -> return "srt"
            "text/x-ssa", "text/x-ass" -> return "ass"
        }
        if (firstBytes != null && firstBytes.isNotEmpty()) {
            val head = String(firstBytes, 0, minOf(firstBytes.size, 64), Charsets.UTF_8)
                .trimStart('\uFEFF', ' ', '\t', '\r', '\n')
            if (head.startsWith("WEBVTT")) return "vtt"
            if (head.startsWith("[Script Info]")) return "ass"
        }
        return extensionFromPath(urlPath, SAFE_SUBTITLE_EXTENSIONS) ?: "vtt"
    }

    fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(String.format(Locale.US, "%02x", b))
        }
        return sb.toString()
    }
}

/**
 * Throttles `kept` progress events to at most twice per second while downloading,
 * while always emitting immediately on any state change.
 */
class KeepEventThrottle(private val minIntervalMs: Long = KeepPlan.EVENT_THROTTLE_MS) {
    private val lastEmittedState = HashMap<String, KeepState>()
    private val lastEmitAtMs = HashMap<String, Long>()

    fun shouldEmit(key: String, state: KeepState, nowMs: Long, force: Boolean = false): Boolean {
        val prevState = lastEmittedState[key]
        val prevTime = lastEmitAtMs[key]
        val stateChanged = prevState != state
        if (force || stateChanged || prevTime == null || nowMs - prevTime >= minIntervalMs) {
            lastEmittedState[key] = state
            lastEmitAtMs[key] = nowMs
            return true
        }
        return false
    }

    fun forget(key: String) {
        lastEmittedState.remove(key)
        lastEmitAtMs.remove(key)
    }
}

/**
 * Serializes transfer runner lifetime so two runner threads never run concurrently
 * and a newly attached host is never stranded without a runner.
 */
class TransferRunnerGate {
    private var nextRunnerId: Long = 1L
    private var activeRunnerId: Long? = null
    private var hostAttached: Boolean = false

    fun onHostAttached(): Long? {
        hostAttached = true
        if (activeRunnerId != null) return null
        val id = nextRunnerId++
        activeRunnerId = id
        return id
    }

    fun onHostDetached() {
        hostAttached = false
    }

    /** Clears host attachment when the loop exits cleanly while keeping this runner active until finally. */
    fun onRunnerExitLoop(runnerId: Long) {
        if (activeRunnerId == runnerId) {
            hostAttached = false
        }
    }

    /** Runs in finally: only clears if this runner is still current, and hands off if a new host attached meanwhile. */
    fun onRunnerFinally(runnerId: Long): Long? {
        if (activeRunnerId != runnerId) return null
        if (hostAttached) {
            val id = nextRunnerId++
            activeRunnerId = id
            return id
        }
        activeRunnerId = null
        return null
    }

    fun activeRunnerId(): Long? = activeRunnerId
}

/**
 * Guards `KeepTransferService` against stale posted `finishHost` runnables stopping a newer `onStartCommand`.
 */
class ServiceHostGate {
    private var nextHostId: Long = 1L
    private var activeHostId: Long? = null
    private var activeStartId: Int = 0
    private var activeStopped: Boolean = false

    fun onStartCommand(startId: Int): ServiceStartAction {
        if (activeHostId == null || activeStopped) {
            val id = nextHostId++
            activeHostId = id
            activeStartId = startId
            activeStopped = false
            return ServiceStartAction.AttachNew(id)
        }
        activeStartId = startId
        return ServiceStartAction.WakeExisting
    }

    fun onHostFinished(hostId: Long): Boolean {
        if (activeHostId != hostId || activeStopped) return false
        activeStopped = true
        return true
    }

    /** Returns the latest `startId` for `stopSelf(startId)`, or null if a newer host has already replaced this one. */
    fun onStopRunnable(hostId: Long): Int? {
        if (activeHostId != hostId) return null
        val sid = activeStartId
        activeHostId = null
        activeStopped = false
        return sid
    }

    /** Returns the active host id if it was not yet stopped, then clears active state. */
    fun onDestroy(): Long? {
        val id = if (!activeStopped) activeHostId else null
        activeHostId = null
        activeStopped = false
        return id
    }
}
