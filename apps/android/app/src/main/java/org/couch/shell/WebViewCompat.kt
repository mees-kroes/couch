package org.couch.shell

import java.net.URI
import java.util.concurrent.ConcurrentHashMap

/**
 * Decides whether the device's Android System WebView can run `/` (the modern Couch web app)
 * or should fall back to `/t56/` (the Chromium 56 compatibility build) when `/t56/` answers.
 */
object WebViewCompat {

    /**
     * Minimum Chromium major version required by `/` (verified against page/site and @mdn/browser-compat-data):
     *
     * - Chromium 105: CSS Container Queries and cqw/cqh units (css/deck.css:5, css/base.css:94,99-103,
     *   css/phone.css:31,44,47,59,83,93,131,133,225, css/desktop.css:4,23,34,91,104,117-119,122,147,165,252).
     *   Below 105, card logos lose scaling/position on TV and phone and phone row/wall cards collapse.
     * - Hard floors below 105: inert (102, js/tv.js:1409), top-level await SyntaxError (89, js/main.js:92),
     *   aspect-ratio & :is() (88, css/base.css:38,87,89), inset (87, css/base.css:43, css/phone.css:2),
     *   Element.replaceChildren & :focus-visible (86, js/tv.js:70, css/base.css:38), ??= (85, js/waiting.js:147),
     *   flex gap (84, css/base.css:118), optional chaining/nullish coalescing (80, js/art.js:19,41).
     * - Features newer than 105 in site/ degrade safely on 105+: 100dvh (108, css/deck.css:4 falls back to 1fr),
     *   text-wrap: pretty (117, css/base.css:180), mask-composite: intersect (120, @supports-guarded in
     *   css/picture.css:11,35), scrollbar-width: none (121, cosmetic; unsupported on Android WebView).
     */
    const val MIN_MODERN_CHROMIUM_MAJOR = 105

    private val LEADING_MAJOR = Regex("^(\\d+)\\.")
    private val UA_CHROME_MAJOR = Regex("Chrome/(\\d+)\\.")

    fun parseChromiumMajor(packageVersionName: String?, userAgent: String?): Int? {
        if (!packageVersionName.isNullOrBlank()) {
            val trimmed = packageVersionName.trim()
            LEADING_MAJOR.find(trimmed)?.groupValues?.getOrNull(1)?.toIntOrNull()?.let { return it }
            trimmed.toIntOrNull()?.let { return it }
        }
        if (!userAgent.isNullOrBlank()) {
            UA_CHROME_MAJOR.find(userAgent)?.groupValues?.getOrNull(1)?.toIntOrNull()?.let { return it }
        }
        return null
    }

    fun needsLegacyBundle(chromiumMajor: Int?): Boolean =
        chromiumMajor != null && chromiumMajor < MIN_MODERN_CHROMIUM_MAJOR

    fun buildT56ProbeUrl(baseUrl: String): String = "${baseUrl.trimEnd('/')}/t56/"

    fun buildAppUrl(baseUrl: String, isTv: Boolean, useLegacyT56: Boolean): String {
        val normalizedBase = baseUrl.trimEnd('/')
        val uri = URI(normalizedBase)
        val rawPath = uri.rawPath.orEmpty()
        val nextPath = if (useLegacyT56) {
            val cleanPath = rawPath.trimEnd('/')
            if (cleanPath.endsWith("/t56")) "$cleanPath/" else "$cleanPath/t56/"
        } else {
            if (rawPath.isEmpty()) "/" else rawPath
        }

        val existingParams = uri.rawQuery.orEmpty()
            .split('&')
            .filter { it.isNotEmpty() }
            .toMutableList()
        val hasView = existingParams.any { it.startsWith("view=") || it == "view" }
        val hasChrome = existingParams.any { it.startsWith("chrome=") || it == "chrome" }
        if (!hasView) existingParams.add("view=${if (isTv) "tv" else "phone"}")
        if (!hasChrome) existingParams.add("chrome=0")

        val portPart = if (uri.port != -1) ":${uri.port}" else ""
        val queryPart = if (existingParams.isNotEmpty()) "?${existingParams.joinToString("&")}" else ""
        return "${uri.scheme}://${uri.host}$portPart$nextPath$queryPart"
    }
}

/**
 * Per-app-start cache of the `/t56/` probe so the shell makes at most one probe per server
 * per launch when running on an older WebView.
 */
class LegacyRouteChooser(
    private val chromiumMajor: Int?,
    private val probeT56: (String) -> Boolean,
) {
    private val probed = ConcurrentHashMap<String, Boolean>()

    fun shouldUseLegacy(baseUrl: String): Boolean {
        if (!WebViewCompat.needsLegacyBundle(chromiumMajor)) return false
        val key = baseUrl.trimEnd('/')
        probed[key]?.let { return it }
        val available = try {
            probeT56(WebViewCompat.buildT56ProbeUrl(key))
        } catch (_: Exception) {
            false
        }
        probed[key] = available
        return available
    }

    fun resolveUrl(baseUrl: String, isTv: Boolean): String =
        WebViewCompat.buildAppUrl(baseUrl, isTv, shouldUseLegacy(baseUrl))
}
