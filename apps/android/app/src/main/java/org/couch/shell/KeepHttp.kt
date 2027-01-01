package org.couch.shell

import java.io.ByteArrayInputStream
import java.io.File
import java.io.FileInputStream
import java.io.InputStream
import java.net.URI
import java.util.Locale

data class MimeInfo(
    val mimeType: String,
    val encoding: String?,
)

sealed class KeptRequestAuth {
    data class Allowed(val name: String, val isHead: Boolean) : KeptRequestAuth()
    data class Denied(val statusCode: Int, val reason: String) : KeptRequestAuth()
}

data class HttpFilePlan(
    val statusCode: Int,
    val reasonPhrase: String,
    val mimeType: String,
    val encoding: String?,
    val headers: Map<String, String>,
    val startOffset: Long,
    val contentLength: Long,
    val sendBody: Boolean,
)

data class OpenedFileResponse(
    val plan: HttpFilePlan,
    val stream: InputStream,
)

/**
 * Pure-Kotlin HTTP rules for `/kept/<name>` and offline page responses, including
 * strict same-origin/flat-name authorization, MIME typing, and RFC 9110 `Range` handling.
 */
object KeepHttp {

    private val BYTE_RANGE_REGEX = Regex("(?i)^bytes\\s*=\\s*(\\d*)-(\\d*)$")

    fun mimeAndEncoding(fileNameOrPath: String): MimeInfo {
        val clean = fileNameOrPath.substringBefore('?').substringBefore('#')
        val ext = clean.substringAfterLast('/', clean).substringAfterLast('.', "").lowercase(Locale.US)
        return when (ext) {
            "html", "htm" -> MimeInfo("text/html", "utf-8")
            "js", "mjs" -> MimeInfo("application/javascript", "utf-8")
            "css" -> MimeInfo("text/css", "utf-8")
            "json" -> MimeInfo("application/json", "utf-8")
            "svg" -> MimeInfo("image/svg+xml", "utf-8")
            "vtt" -> MimeInfo("text/vtt", "utf-8")
            "srt" -> MimeInfo("application/x-subrip", "utf-8")
            "ass", "ssa" -> MimeInfo("text/x-ssa", "utf-8")
            "txt" -> MimeInfo("text/plain", "utf-8")
            "xml" -> MimeInfo("application/xml", "utf-8")
            "webmanifest" -> MimeInfo("application/manifest+json", "utf-8")
            "jpg", "jpeg" -> MimeInfo("image/jpeg", null)
            "png" -> MimeInfo("image/png", null)
            "webp" -> MimeInfo("image/webp", null)
            "gif" -> MimeInfo("image/gif", null)
            "ico" -> MimeInfo("image/x-icon", null)
            "woff2" -> MimeInfo("font/woff2", null)
            "woff" -> MimeInfo("font/woff", null)
            "ttf" -> MimeInfo("font/ttf", null)
            "otf" -> MimeInfo("font/otf", null)
            "mkv" -> MimeInfo("video/x-matroska", null)
            "mp4", "m4v" -> MimeInfo("video/mp4", null)
            "webm" -> MimeInfo("video/webm", null)
            "ts" -> MimeInfo("video/mp2t", null)
            "mov" -> MimeInfo("video/quicktime", null)
            "avi" -> MimeInfo("video/x-msvideo", null)
            else -> MimeInfo("application/octet-stream", null)
        }
    }

    /**
     * Authorizes a `/kept/<name>` request:
     * - Only from the app's own configured origin (checked on URL, Origin, Referer, Sec-Fetch-Site).
     * - Only flat names (never paths, `..`, or percent-encoded separators).
     * - Only names currently in the kept list.
     * - Only GET or HEAD.
     */
    fun authorizeKeptRequest(
        rawUrl: String,
        method: String?,
        requestHeaders: Map<String, String>?,
        allowedOrigin: String?,
        allowedNames: Set<String>,
    ): KeptRequestAuth {
        val expectedOrigin = KeepPlan.originOf(allowedOrigin)
            ?: return KeptRequestAuth.Denied(403, "Forbidden")
        val reqOrigin = KeepPlan.originOf(rawUrl)
        if (reqOrigin == null || reqOrigin != expectedOrigin) {
            return KeptRequestAuth.Denied(403, "Forbidden")
        }

        val upperMethod = method?.uppercase(Locale.US) ?: "GET"
        if (upperMethod != "GET" && upperMethod != "HEAD") {
            return KeptRequestAuth.Denied(405, "Method Not Allowed")
        }

        val originHeader = headerIgnoreCase(requestHeaders, "Origin")?.trim()
        if (!originHeader.isNullOrEmpty()) {
            val hOrigin = KeepPlan.originOf(originHeader)
            if (hOrigin == null || hOrigin != expectedOrigin) {
                return KeptRequestAuth.Denied(403, "Forbidden")
            }
        }

        val refererHeader = headerIgnoreCase(requestHeaders, "Referer")?.trim()
        if (!refererHeader.isNullOrEmpty()) {
            val rOrigin = KeepPlan.originOf(refererHeader)
            if (rOrigin == null || rOrigin != expectedOrigin) {
                return KeptRequestAuth.Denied(403, "Forbidden")
            }
        }

        val secFetchSite = headerIgnoreCase(requestHeaders, "Sec-Fetch-Site")?.trim()?.lowercase(Locale.US)
        if (!secFetchSite.isNullOrEmpty() && secFetchSite != "same-origin" && secFetchSite != "none") {
            return KeptRequestAuth.Denied(403, "Forbidden")
        }

        val rawPath = try {
            URI(rawUrl).rawPath.orEmpty()
        } catch (_: Exception) {
            return KeptRequestAuth.Denied(403, "Forbidden")
        }
        if (!rawPath.startsWith("/kept/")) {
            return KeptRequestAuth.Denied(404, "Not Found")
        }
        val name = rawPath.substring("/kept/".length)
        if (!KeepPlan.isValidKeptName(name)) {
            return KeptRequestAuth.Denied(403, "Forbidden")
        }
        if (name !in allowedNames) {
            return KeptRequestAuth.Denied(404, "Not Found")
        }
        return KeptRequestAuth.Allowed(name = name, isHead = upperMethod == "HEAD")
    }

    /**
     * Extracts a valid flat `/kept/<name>` from either a relative `/kept/<name>` reference
     * or a same-origin `<allowedOrigin>/kept/<name>` URL (used for local subtitle/poster resolution).
     */
    fun extractKeptAssetName(rawRef: String?, allowedOrigin: String?): String? {
        val trimmed = rawRef?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        val rawPath = if (trimmed.startsWith("/kept/")) {
            trimmed.substringBefore('?').substringBefore('#')
        } else {
            val expectedOrigin = KeepPlan.originOf(allowedOrigin) ?: return null
            val refOrigin = KeepPlan.originOf(trimmed) ?: return null
            if (refOrigin != expectedOrigin) return null
            try {
                URI(trimmed).rawPath.orEmpty()
            } catch (_: Exception) {
                return null
            }
        }
        if (!rawPath.startsWith("/kept/")) return null
        val name = rawPath.substring("/kept/".length)
        return if (KeepPlan.isValidKeptName(name)) name else null
    }

    /**
     * Plans HTTP status, headers, byte offset, and exact content length for serving a local file,
     * supporting full responses (200), single byte ranges (206), and unsatisfiable ranges (416).
     */
    fun planFileResponse(
        fileName: String,
        fileLength: Long,
        rangeHeader: String?,
        isHead: Boolean = false,
        cacheControl: String = "no-store",
    ): HttpFilePlan {
        val safeLen = fileLength.coerceAtLeast(0L)
        val mime = mimeAndEncoding(fileName)
        val contentTypeHeader = if (mime.encoding != null) {
            "${mime.mimeType}; charset=${mime.encoding}"
        } else {
            mime.mimeType
        }

        val rawRange = rangeHeader?.trim().orEmpty()
        if (rawRange.isEmpty()) {
            val headers = LinkedHashMap<String, String>(4)
            headers["Content-Type"] = contentTypeHeader
            headers["Content-Length"] = safeLen.toString()
            headers["Accept-Ranges"] = "bytes"
            headers["Cache-Control"] = cacheControl
            return HttpFilePlan(
                statusCode = 200,
                reasonPhrase = "OK",
                mimeType = mime.mimeType,
                encoding = mime.encoding,
                headers = headers,
                startOffset = 0L,
                contentLength = safeLen,
                sendBody = !isHead && safeLen > 0L,
            )
        }

        val parsed = parseByteRange(rawRange, safeLen)
        if (parsed == null) {
            val headers = LinkedHashMap<String, String>(4)
            headers["Content-Type"] = "text/plain; charset=utf-8"
            headers["Content-Range"] = "bytes */$safeLen"
            headers["Content-Length"] = "0"
            headers["Accept-Ranges"] = "bytes"
            return HttpFilePlan(
                statusCode = 416,
                reasonPhrase = "Range Not Satisfiable",
                mimeType = "text/plain",
                encoding = "utf-8",
                headers = headers,
                startOffset = 0L,
                contentLength = 0L,
                sendBody = false,
            )
        }

        val (start, end) = parsed
        val sliceLen = end - start + 1L
        val headers = LinkedHashMap<String, String>(5)
        headers["Content-Type"] = contentTypeHeader
        headers["Content-Range"] = "bytes $start-$end/$safeLen"
        headers["Content-Length"] = sliceLen.toString()
        headers["Accept-Ranges"] = "bytes"
        headers["Cache-Control"] = cacheControl
        return HttpFilePlan(
            statusCode = 206,
            reasonPhrase = "Partial Content",
            mimeType = mime.mimeType,
            encoding = mime.encoding,
            headers = headers,
            startOffset = start,
            contentLength = sliceLen,
            sendBody = !isHead && sliceLen > 0L,
        )
    }

    /**
     * Opens `file` first and reads its size from the open descriptor so a deleted file always returns null (404),
     * never 200 OK with a 0-byte body.
     */
    @JvmOverloads
    fun openFileResponse(
        file: File,
        fileName: String,
        rangeHeader: String?,
        isHead: Boolean = false,
        cacheControl: String = "no-store",
    ): OpenedFileResponse? {
        val fis = try {
            FileInputStream(file)
        } catch (_: Exception) {
            return null
        }
        return try {
            val length = fis.channel.size()
            val plan = planFileResponse(
                fileName = fileName,
                fileLength = length,
                rangeHeader = rangeHeader,
                isHead = isHead,
                cacheControl = cacheControl,
            )
            if (plan.sendBody) {
                if (plan.startOffset > 0L) {
                    fis.channel.position(plan.startOffset)
                }
                OpenedFileResponse(plan, BoundedInputStream(fis, plan.contentLength))
            } else {
                try { fis.close() } catch (_: Exception) { /* ignore */ }
                OpenedFileResponse(plan, ByteArrayInputStream(ByteArray(0)))
            }
        } catch (_: Exception) {
            try { fis.close() } catch (_: Exception) { /* ignore */ }
            null
        }
    }

    /** Parses a single RFC 9110 byte range (`bytes=a-b`, `bytes=a-`, `bytes=-n`) against `fileLength`. */
    fun parseByteRange(rangeHeader: String, fileLength: Long): Pair<Long, Long>? {
        if (fileLength <= 0L) return null
        val match = BYTE_RANGE_REGEX.matchEntire(rangeHeader.trim()) ?: return null
        val startStr = match.groupValues[1]
        val endStr = match.groupValues[2]
        if (startStr.isEmpty() && endStr.isEmpty()) return null

        return if (startStr.isEmpty()) {
            // Suffix range: bytes=-N
            val suffix = endStr.toLongOrNull() ?: return null
            if (suffix <= 0L) return null
            val start = (fileLength - suffix).coerceAtLeast(0L)
            start to (fileLength - 1L)
        } else if (endStr.isEmpty()) {
            // Open-ended range: bytes=A-
            val start = startStr.toLongOrNull() ?: return null
            if (start < 0L || start >= fileLength) return null
            start to (fileLength - 1L)
        } else {
            // Closed range: bytes=A-B
            val start = startStr.toLongOrNull() ?: return null
            val rawEnd = endStr.toLongOrNull() ?: return null
            if (start < 0L || rawEnd < start || start >= fileLength) return null
            val end = minOf(rawEnd, fileLength - 1L)
            start to end
        }
    }

    fun headerIgnoreCase(headers: Map<String, String>?, name: String): String? {
        if (headers == null || headers.isEmpty()) return null
        headers[name]?.let { return it }
        for ((k, v) in headers) {
            if (k.equals(name, ignoreCase = true)) return v
        }
        return null
    }
}

/** InputStream wrapper that yields at most `limit` bytes from `delegate` and closes `delegate` on close. */
class BoundedInputStream(
    private val delegate: InputStream,
    private var remaining: Long,
) : InputStream() {
    override fun read(): Int {
        if (remaining <= 0L) return -1
        val b = delegate.read()
        if (b >= 0) remaining--
        return b
    }

    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (remaining <= 0L) return -1
        val toRead = minOf(len.toLong(), remaining).toInt()
        if (toRead <= 0) return 0
        val n = delegate.read(b, off, toRead)
        if (n > 0) remaining -= n.toLong()
        return n
    }

    override fun available(): Int = minOf(delegate.available().toLong(), remaining).toInt().coerceAtLeast(0)

    override fun close() {
        delegate.close()
    }
}
