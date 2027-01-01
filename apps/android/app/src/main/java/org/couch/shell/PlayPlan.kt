package org.couch.shell

import java.net.URL
import java.util.Locale

/** Plain arithmetic for opening a film. No Android in here, so it is tested without a device. */
object PlayPlan {
    private const val MB = 1024L * 1024L

    /** Film that is still to come, as much as Media3 keeps by itself. */
    private const val AHEAD_BYTES = 144L * MB

    /** Film that was just seen, so that a step back is there at once instead of being fetched again. */
    private const val BEHIND_BYTES = 40L * MB
    private const val BEHIND_MOST_MS = 40_000L
    private const val BEHIND_STEP_MS = 5_000L

    /** Never more than this part of the memory the app may use. */
    private const val HEAP_PERCENT = 55L

    private const val ALMOST_OVER = 0.98

    private const val EMPTY_CHANNEL_MS = 60_000L

    private const val WHY_CHARS = 160
    private const val WHY_DEPTH = 8
    private val ADDRESS = Regex("[a-z][a-z0-9+.-]*://\\S+", RegexOption.IGNORE_CASE)
    private val SPACES = Regex("\\s+")

    fun bufferBytes(maxHeapBytes: Long): Int =
        minOf(AHEAD_BYTES + BEHIND_BYTES, maxHeapBytes * HEAP_PERCENT / 100L).coerceAtLeast(16L * MB).toInt()

    /**
     * How long a stretch behind the picture fits in its share of the memory. A heavy file gets a short one or none:
     * what lies behind would otherwise push out what is to come, and the film would stand still.
     */
    fun behindMs(bufferBytes: Int, fileBytes: Long, durationMs: Long): Int {
        if (fileBytes <= 0L || durationMs <= 0L) return 0
        val share = minOf(BEHIND_BYTES, bufferBytes / 4L)
        val fits = (share.toDouble() * durationMs / fileBytes).toLong()
        return (minOf(fits, BEHIND_MOST_MS) / BEHIND_STEP_MS * BEHIND_STEP_MS).toInt()
    }

    /**
     * Media3 reads the back buffer once when ExoPlayer is built, then calls `discardBuffer(pos - built, true)`
     * while playing and `discardBuffer(pos, false)` as its own valve below 0.5 s ahead (so a heavy version
     * hiccups again and again rather than freezing for good). Push normal discards forward when the current
     * version wants a shorter stretch, never past the position of the film.
     */
    fun discardToUs(positionUs: Long, toKeyframe: Boolean, builtBehindMs: Int, wantedBehindMs: Int): Long {
        if (!toKeyframe || positionUs == Long.MIN_VALUE || positionUs == Long.MIN_VALUE + 1L) return positionUs
        val built = builtBehindMs.coerceAtLeast(0).toLong()
        val wanted = wantedBehindMs.coerceAtLeast(0).toLong()
        if (wanted >= built) return positionUs
        val extraUs = (built - wanted) * 1_000L
        return if (positionUs > Long.MAX_VALUE - extraUs) Long.MAX_VALUE else positionUs + extraUs
    }

    /** The saved place in milliseconds, or null as long as nobody knows how long the file is. */
    fun placeMs(part: Double, durationMs: Long): Long? =
        if (durationMs > 0L && part > 0.0 && part < ALMOST_OVER) (part * durationMs).toLong() else null

    fun isPart(part: Double): Boolean = part > 0.0 && part < ALMOST_OVER

    /**
     * Whether a live channel has nothing to show. A provider does not refuse such a line: it sends a few seconds
     * of black in a list that is already finished, where a real channel goes on and has no end.
     */
    fun isEmptyChannel(isLive: Boolean, goesOn: Boolean, lengthMs: Long): Boolean =
        isLive && !goesOn && lengthMs in 1L..EMPTY_CHANNEL_MS

    /**
     * What a file has and this device does nothing with, or null. To the player that is no error: it plays the sound over
     * a black screen, or the picture in silence. A silent live channel stays, its other lines nearly always sound the same.
     */
    fun missing(hasPicture: Boolean, showsPicture: Boolean, hasSound: Boolean, playsSound: Boolean, isLive: Boolean): String? = when {
        hasPicture && !showsPicture -> "NO_PICTURE"
        hasSound && !playsSound && !isLive -> "NO_SOUND"
        else -> null
    }

    /** Only `http://` or `https://` with a valid host may be opened by the player. */
    fun isPlayable(address: String?): Boolean {
        val trimmed = address?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.any { it < ' ' || it == '\u007f' }) return false
        if (!trimmed.startsWith("http://", ignoreCase = true) &&
            !trimmed.startsWith("https://", ignoreCase = true)
        ) {
            return false
        }
        return try {
            val url = URL(trimmed)
            val scheme = url.protocol.lowercase(Locale.US)
            if (scheme != "http" && scheme != "https") return false
            val authority = url.authority
            if (authority.isNullOrBlank() || authority.any { it.isWhitespace() || it == '\\' }) {
                return false
            }
            if (!ShellConfig.isValidHost(url.host)) return false
            url.port == -1 || url.port in 1..65535
        } catch (_: Exception) {
            false
        }
    }

    /** What really went wrong in one line for the logbook: the innermost cause, never with an address in it. */
    fun whyOf(error: Throwable): String {
        var inner = error
        repeat(WHY_DEPTH) { inner = inner.cause ?: return@repeat }
        val words = inner.message.orEmpty().replace(ADDRESS, "<address>").replace(SPACES, " ").trim()
        return (if (words.isEmpty()) inner.javaClass.simpleName else "${inner.javaClass.simpleName}: $words").take(WHY_CHARS)
    }
}
