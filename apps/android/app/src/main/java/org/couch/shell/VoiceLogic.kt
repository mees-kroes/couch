package org.couch.shell

import java.util.Locale

/**
 * Pure JVM decision logic for voice search (zero Android framework imports, unit-tested directly).
 *
 * Covers:
 * - Language tag resolution (short codes such as "nl", "en" -> full BCP-47 tags like "nl-NL", "en-US")
 * - Permanent microphone refusal & availability rules
 * - SpeechRecognizer error code mapping to silence / refused / failed
 * - Exactly-one-end-per-listen state machine & 12-second timeout policy (never retains recognised words)
 */
object VoiceLogic {

    const val TIMEOUT_MS: Long = 12_000L

    // Android SpeechRecognizer error code constants (mirrored here to keep this file Android-free).
    const val ERROR_SPEECH_TIMEOUT: Int = 6
    const val ERROR_NO_MATCH: Int = 7
    const val ERROR_INSUFFICIENT_PERMISSIONS: Int = 9

    private val LANGUAGE_TAGS: Map<String, String> = mapOf(
        "cs" to "cs-CZ",
        "da" to "da-DK",
        "de" to "de-DE",
        "el" to "el-GR",
        "en" to "en-US",
        "es" to "es-ES",
        "fi" to "fi-FI",
        "fr" to "fr-FR",
        "hu" to "hu-HU",
        "it" to "it-IT",
        "nb" to "nb-NO",
        "nl" to "nl-NL",
        "no" to "nb-NO",
        "pl" to "pl-PL",
        "pt" to "pt-PT",
        "ro" to "ro-RO",
        "ru" to "ru-RU",
        "sq" to "sq-AL",
        "sv" to "sv-SE",
        "tr" to "tr-TR",
        "uk" to "uk-UA",
    )

    private val FULL_TAG_RE = Regex("^([a-zA-Z]{2,3})[-_]([a-zA-Z]{2})$")

    fun toLanguageTag(raw: String?, fallbackTag: String = "en-US"): String {
        val cleaned = raw?.trim().orEmpty()
        if (cleaned.isNotEmpty()) {
            FULL_TAG_RE.matchEntire(cleaned)?.let { m ->
                val lang = m.groupValues[1].lowercase(Locale.US)
                val region = m.groupValues[2].uppercase(Locale.US)
                return "$lang-$region"
            }
            val lower = cleaned.lowercase(Locale.US)
            LANGUAGE_TAGS[lower]?.let { return it }
            val base = lower.substringBefore('-').substringBefore('_')
            LANGUAGE_TAGS[base]?.let { return it }
        }
        val fb = fallbackTag.trim()
        if (fb.isNotEmpty()) {
            FULL_TAG_RE.matchEntire(fb)?.let { m ->
                return "${m.groupValues[1].lowercase(Locale.US)}-${m.groupValues[2].uppercase(Locale.US)}"
            }
            LANGUAGE_TAGS[fb.lowercase(Locale.US)]?.let { return it }
        }
        return "en-US"
    }

    fun isPermanentlyRefused(granted: Boolean, askedBefore: Boolean, shouldShowRationale: Boolean): Boolean =
        !granted && askedBefore && !shouldShowRationale

    fun canListen(
        recognitionAvailable: Boolean,
        granted: Boolean,
        askedBefore: Boolean,
        shouldShowRationale: Boolean,
    ): Boolean = recognitionAvailable && !isPermanentlyRefused(granted, askedBefore, shouldShowRationale)

    fun mapSpeechError(errorCode: Int): String = when (errorCode) {
        ERROR_SPEECH_TIMEOUT, ERROR_NO_MATCH -> "silence"
        ERROR_INSUFFICIENT_PERMISSIONS -> "refused"
        else -> "failed"
    }
}

data class VoiceEvent(
    val state: String,
    val text: String? = null,
    val isFinal: Boolean = false,
    val why: String? = null,
) {
    companion object {
        fun listening(): VoiceEvent = VoiceEvent(state = "listening")
        fun partial(text: String): VoiceEvent = VoiceEvent(state = "heard", text = text, isFinal = false)
        fun finalResult(text: String): VoiceEvent = VoiceEvent(state = "heard", text = text, isFinal = true)
        fun off(why: String): VoiceEvent = VoiceEvent(state = "off", why = why)
    }
}

data class VoiceStartResult(
    val sessionId: Int,
    val previousEnded: VoiceEvent?,
)

/**
 * Enforces one recogniser at a time and strictly one terminal event (final heard OR off) per listen.
 * Never retains any recognised words.
 */
class VoiceSessionGate {
    private var nextId: Int = 0
    private var activeId: Int = 0
    private var readyEmitted: Boolean = false

    fun activeSessionId(): Int = activeId

    fun isActive(sessionId: Int): Boolean = activeId != 0 && activeId == sessionId

    fun start(): VoiceStartResult {
        val prev = if (activeId != 0) VoiceEvent.off("stopped") else null
        nextId += 1
        activeId = nextId
        readyEmitted = false
        return VoiceStartResult(activeId, prev)
    }

    fun onReady(sessionId: Int): VoiceEvent? {
        if (!isActive(sessionId) || readyEmitted) return null
        readyEmitted = true
        return VoiceEvent.listening()
    }

    fun onPartial(sessionId: Int, rawText: String?): VoiceEvent? {
        if (!isActive(sessionId)) return null
        val text = rawText?.trim().orEmpty()
        if (text.isEmpty()) return null
        return VoiceEvent.partial(text)
    }

    fun onResults(sessionId: Int, rawText: String?): VoiceEvent? {
        if (!isActive(sessionId)) return null
        activeId = 0
        readyEmitted = false
        val text = rawText?.trim().orEmpty()
        return if (text.isNotEmpty()) VoiceEvent.finalResult(text) else VoiceEvent.off("silence")
    }

    fun onError(sessionId: Int, errorCode: Int): VoiceEvent? {
        if (!isActive(sessionId)) return null
        activeId = 0
        readyEmitted = false
        return VoiceEvent.off(VoiceLogic.mapSpeechError(errorCode))
    }

    fun onTimeout(sessionId: Int): VoiceEvent? {
        if (!isActive(sessionId)) return null
        activeId = 0
        readyEmitted = false
        return VoiceEvent.off("failed")
    }

    fun onPermissionResult(sessionId: Int, granted: Boolean): VoiceEvent? {
        if (!isActive(sessionId)) return null
        if (granted) return null
        activeId = 0
        readyEmitted = false
        return VoiceEvent.off("refused")
    }

    fun stop(): VoiceEvent? {
        if (activeId == 0) return null
        activeId = 0
        readyEmitted = false
        return VoiceEvent.off("stopped")
    }

    fun cancelSilently() {
        activeId = 0
        readyEmitted = false
    }
}
