package org.couch.shell

import android.webkit.JavascriptInterface
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Decides whether a caller may receive the player bridge through [CouchDoor.enter].
 *
 * Where WebView supports DOCUMENT_START_SCRIPT, only the per-launch random word opens the door,
 * checked in constant time and usable as often as frames of the configured server ask.
 * On older WebViews without it, only the first call after the main page starts loading opens the door.
 */
class CouchDoorGate @JvmOverloads constructor(
    val canUseWord: Boolean,
    word: String = generateWord(),
) {
    @Volatile
    var usesWord: Boolean = canUseWord
        private set

    private val wordBytes: ByteArray = word.toByteArray(Charsets.UTF_8)
    private val scriptSource: String = "window.__couchWord=\"$word\""
    private val firstComeOpen = AtomicBoolean(true)

    fun documentStartScript(): String = scriptSource

    /** Whether the word reaches the pages of this server. When WebView makes no rule of its address, it is first come here too. */
    fun wordArrives(isSo: Boolean) {
        usesWord = canUseWord && isSo
    }

    fun resetForMainPage() {
        firstComeOpen.set(true)
    }

    fun mayEnter(candidate: String?): Boolean {
        if (usesWord) {
            if (candidate == null || wordBytes.isEmpty()) return false
            return MessageDigest.isEqual(wordBytes, candidate.toByteArray(Charsets.UTF_8))
        }
        return firstComeOpen.compareAndSet(true, false)
    }

    companion object {
        const val WORD_BYTES = 32
        private const val HEX_DIGITS = "0123456789abcdef"

        @JvmOverloads
        fun generateWord(random: SecureRandom = SecureRandom()): String {
            val bytes = ByteArray(WORD_BYTES)
            random.nextBytes(bytes)
            val out = CharArray(WORD_BYTES * 2)
            for (i in bytes.indices) {
                val b = bytes[i].toInt() and 0xff
                out[i * 2] = HEX_DIGITS[b ushr 4]
                out[i * 2 + 1] = HEX_DIGITS[b and 0x0f]
            }
            return String(out)
        }
    }
}

/**
 * Sole object bound to `window.CouchAndroid` in WebView. Exposing only [enter] keeps third-party
 * frames (such as trailer embeds) from reaching player or shell methods directly.
 */
class CouchDoor(
    private val bridge: CouchPlayerBridge,
    private val gate: CouchDoorGate,
) {
    @JavascriptInterface
    fun enter(word: String?): CouchPlayerBridge? = if (gate.mayEnter(word)) bridge else null
}
