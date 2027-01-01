package org.couch.shell

import java.net.URI
import java.util.Locale

enum class StartupMode {
    OPEN_SAVED,
    OPEN_DEFAULT_UNSAVED,
    ASK_SETUP,
}

data class StartupDecision(
    val mode: StartupMode,
    val serverUrl: String?,
)

/**
 * Pure build-setting and server-address rules shared by runtime startup and JVM tests.
 * No host names or private addresses live in the source.
 */
object ShellConfig {

    private val JAVA_KEYWORDS = setOf(
        "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class",
        "const", "continue", "default", "do", "double", "else", "enum", "extends", "final",
        "finally", "float", "for", "goto", "if", "implements", "import", "instanceof", "int",
        "interface", "long", "native", "new", "package", "private", "protected", "public",
        "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this",
        "throw", "throws", "transient", "try", "void", "volatile", "while", "true", "false", "null",
    )

    private val PACKAGE_NAME_REGEX = Regex("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z][a-zA-Z0-9_]*)+$")
    private val OTHER_SCHEME_REGEX = Regex("^[a-zA-Z][a-zA-Z0-9+.-]*:")
    private val HOST_PORT_REGEX = Regex("^[^:/?#]+:\\d+(?:/.*)?$")
    private val IPV6_HOST_REGEX = Regex("^\\[[0-9a-fA-F:]+](?::\\d+)?(?:/.*)?$")
    private val IPV4_OCTET_REGEX = Regex("^(?:0|[1-9][0-9]{0,2})$")
    private val IPV6_GROUP_REGEX = Regex("^[0-9a-f]{1,4}$")
    private val ALL_DIGITS_REGEX = Regex("^[0-9]+$")
    private val HEX_INT_REGEX = Regex("^0x[0-9a-f]+$")
    private val HOME_SUFFIXES = listOf(".local", ".lan", ".home", ".internal", ".home.arpa")

    fun isValidPackageName(raw: String?): Boolean {
        val trimmed = raw?.trim() ?: return false
        if (!PACKAGE_NAME_REGEX.matches(trimmed)) return false
        return trimmed.split('.').none { it in JAVA_KEYWORDS }
    }

    fun isValidHost(host: String?): Boolean {
        if (host.isNullOrBlank()) return false
        if (host.any { it.isWhitespace() || it == '\\' || it == '/' || it == '?' || it == '#' || it == '@' }) {
            return false
        }
        if (host.startsWith('.') || host.contains("..")) return false
        val withoutTrailingDot = if (host.endsWith('.')) host.dropLast(1) else host
        if (withoutTrailingDot.isEmpty() || withoutTrailingDot.endsWith('.')) return false
        return true
    }

    /**
     * Returns true only for addresses on a home/local network: RFC 1918 / link-local / loopback /
     * CGNAT IPv4, IPv6 ::1 / fc00::/7 / fe80::/10, single-label hostnames, and local-use suffixes.
     * Odd numeric IP shapes (hex, integer, leading-zero octal) and public look-alikes return false.
     */
    fun isHomeHost(rawHost: String?): Boolean {
        val host = rawHost?.trim()?.lowercase(Locale.US).orEmpty()
        if (host.isEmpty() || host.any { it.isWhitespace() }) return false

        if (host.startsWith('[')) {
            if (!host.endsWith(']')) return false
            return isHomeIpv6(host.substring(1, host.length - 1))
        }
        if (host.contains(':')) {
            return isHomeIpv6(host)
        }

        parseCanonicalIpv4Home(host)?.let { return it }

        val name = if (host.endsWith('.')) host.dropLast(1) else host
        if (name.isEmpty() || name.startsWith('.') || name.endsWith('.') || name.contains("..")) {
            return false
        }
        if (!name.contains('.')) {
            if (ALL_DIGITS_REGEX.matches(name) || HEX_INT_REGEX.matches(name)) return false
            return true
        }
        return HOME_SUFFIXES.any { suffix -> name.length > suffix.length && name.endsWith(suffix) }
    }

    private fun parseCanonicalIpv4Home(host: String): Boolean? {
        val parts = host.split('.')
        if (parts.size != 4) return null
        val octets = IntArray(4)
        for (i in 0..3) {
            if (!IPV4_OCTET_REGEX.matches(parts[i])) return null
            val v = parts[i].toIntOrNull() ?: return null
            if (v !in 0..255) return null
            octets[i] = v
        }
        val a = octets[0]
        val b = octets[1]
        return a == 10 ||
            (a == 172 && b in 16..31) ||
            (a == 192 && b == 168) ||
            (a == 169 && b == 254) ||
            a == 127 ||
            (a == 100 && b in 64..127)
    }

    private fun isHomeIpv6(inner: String): Boolean {
        if (inner.isEmpty()) return false
        val halves = inner.split("::")
        if (halves.size > 2) return false
        val left = if (halves[0].isEmpty()) emptyList() else halves[0].split(':')
        val right = if (halves.size == 2 && halves[1].isNotEmpty()) halves[1].split(':') else emptyList()
        if (halves.size == 1) {
            if (left.size != 8) return false
        } else {
            if (left.size + right.size >= 8) return false
        }
        val groups = IntArray(8)
        var idx = 0
        for (part in left) {
            if (!IPV6_GROUP_REGEX.matches(part)) return false
            groups[idx++] = part.toInt(16)
        }
        idx += 8 - left.size - right.size
        for (part in right) {
            if (!IPV6_GROUP_REGEX.matches(part)) return false
            groups[idx++] = part.toInt(16)
        }
        val isLoopback = groups[0] == 0 && groups[1] == 0 && groups[2] == 0 && groups[3] == 0 &&
            groups[4] == 0 && groups[5] == 0 && groups[6] == 0 && groups[7] == 1
        if (isLoopback) return true
        if ((groups[0] and 0xfe00) == 0xfc00) return true
        if ((groups[0] and 0xffc0) == 0xfe80) return true
        return false
    }

    /**
     * Validates an optional build-time default server: must include https:// (or http:// only for
     * a home address), with a valid host and no credentials, query, or fragment.
     */
    fun normalizeDefaultServer(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.any { it.isWhitespace() }) return null
        return try {
            val uri = URI(trimmed)
            val scheme = uri.scheme?.lowercase(Locale.US) ?: return null
            if (scheme != "https" && scheme != "http") return null
            val host = uri.host
            if (!isValidHost(host)) return null
            if (uri.port != -1 && uri.port !in 1..65535) return null
            if (scheme == "http" && !isHomeHost(host)) return null
            if (uri.userInfo != null || uri.query != null || uri.fragment != null) return null
            trimmed.trimEnd('/')
        } catch (_: Exception) {
            null
        }
    }

    /**
     * Parses a user-entered server address, safest first.
     * `https://` typed: only that. `http://` typed: also what was typed, after https:// when there is no port in it
     * (a public server sends everybody on to https:// anyway, and the page may not travel along to another origin).
     * Bare names try https:// only for public addresses; home addresses try https:// then http://.
     */
    fun parseAddressCandidates(raw: String?): List<String>? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.any { it.isWhitespace() }) return null

        val explicitHttp = trimmed.startsWith("http://", ignoreCase = true) ||
            trimmed.startsWith("https://", ignoreCase = true)
        if (explicitHttp) {
            return try {
                val uri = URI(trimmed)
                val scheme = uri.scheme?.lowercase(Locale.US) ?: return null
                if ((scheme != "http" && scheme != "https") || !isValidHost(uri.host)) return null
                if (uri.port != -1 && uri.port !in 1..65535) return null
                val typed = trimmed.trimEnd('/')
                if (scheme == "http" && uri.port == -1) {
                    listOf("https://" + typed.substring("http://".length), typed)
                } else {
                    listOf(typed)
                }
            } catch (_: Exception) {
                null
            }
        }

        if (trimmed.contains("://")) return null
        val looksLikeOtherScheme = OTHER_SCHEME_REGEX.containsMatchIn(trimmed) &&
            !HOST_PORT_REGEX.matches(trimmed) &&
            !IPV6_HOST_REGEX.matches(trimmed)
        if (looksLikeOtherScheme) return null

        return try {
            val probe = URI("https://$trimmed")
            val host = probe.host
            if (!isValidHost(host)) return null
            if (probe.port != -1 && probe.port !in 1..65535) return null
            val clean = trimmed.trimEnd('/')
            if (isHomeHost(host)) {
                listOf("https://$clean", "http://$clean")
            } else {
                listOf("https://$clean")
            }
        } catch (_: Exception) {
            null
        }
    }

    /**
     * Decides what to show on startup:
     * - If the user already has a saved server URL, open it directly.
     * - Else if a valid COUCH_DEFAULT_SERVER was built in, open it straight away without
     *   saving it yet (it is saved once the server actually answers).
     * - Otherwise show the first-run address setup screen.
     */
    fun resolveStartup(savedUrl: String?, defaultServer: String?): StartupDecision {
        val saved = savedUrl?.trim()?.takeIf { it.isNotEmpty() }
        if (saved != null) {
            return StartupDecision(StartupMode.OPEN_SAVED, saved)
        }
        val builtIn = normalizeDefaultServer(defaultServer)
        if (builtIn != null) {
            return StartupDecision(StartupMode.OPEN_DEFAULT_UNSAVED, builtIn)
        }
        return StartupDecision(StartupMode.ASK_SETUP, null)
    }

    /**
     * Pre-fills the address input when opening setup (e.g. from the offline screen's
     * "Change address" button when the default server was unreachable).
     */
    fun setupInitialText(lastAttemptRaw: String?, savedUrl: String?, defaultServer: String?): String {
        return lastAttemptRaw?.trim()?.takeIf { it.isNotEmpty() }
            ?: savedUrl?.trim()?.takeIf { it.isNotEmpty() }
            ?: normalizeDefaultServer(defaultServer)
            ?: ""
    }
}
