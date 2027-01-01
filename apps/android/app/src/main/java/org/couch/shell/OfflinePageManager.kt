package org.couch.shell

import android.content.Context
import android.os.SystemClock
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Manages the offline copy of the Couch web page (`files.json`) and serves both `/kept/<name>`
 * and offline page files from `WebViewClient.shouldInterceptRequest` on phones and tablets.
 *
 * Construction performs zero disk or network I/O; active release metadata is loaded lazily on
 * WebView's background IO thread.
 */
class OfflinePageManager(context: Context) {

    private val appCtx = context.applicationContext
    private val store = OfflinePageFiles(File(appCtx.filesDir, "offline_page"))
    private val syncRunning = AtomicBoolean(false)
    private val visitLock = Any()

    @Volatile
    private var cacheLoaded: Boolean = false

    @Volatile
    private var cachedActive: ActiveOfflinePage? = null

    @Volatile
    private var visitActive: ActiveOfflinePage? = null

    @Volatile
    private var servingOfflineVisit: Boolean = false

    fun isServingOfflineVisit(): Boolean = servingOfflineVisit

    fun resetVisitState() {
        synchronized(visitLock) {
            servingOfflineVisit = false
            visitActive = null
        }
    }

    /** Cached page base path (`""` or `"/t56"`) for [origin], or null when no copy exists. Call off UI thread. */
    fun cachedBasePathForOrigin(origin: String?): String? = activeForOrigin(origin)?.basePath

    /** Lazily loads the active offline page copy if it matches `allowedOrigin`. Never called on UI thread. */
    private fun activeForOrigin(allowedOrigin: String?): ActiveOfflinePage? {
        val normOrigin = KeepPlan.originOf(allowedOrigin) ?: return null
        if (!cacheLoaded) {
            val loaded = store.loadActive()
            synchronized(visitLock) {
                if (!cacheLoaded) {
                    cachedActive = loaded
                    cacheLoaded = true
                }
            }
        }
        val active = cachedActive ?: return null
        return if (active.origin == normOrigin) active else null
    }

    /** Called off the main thread after a live page load succeeds. Checks `files.json` and updates the copy. */
    fun syncInBackground(serverBaseUrl: String, loadedPageUrl: String) {
        val cleanServer = serverBaseUrl.trim().trimEnd('/')
        if (cleanServer.isEmpty()) return
        if (!syncRunning.compareAndSet(false, true)) return

        Thread({
            try {
                runSyncLocked(cleanServer, loadedPageUrl)
            } catch (_: Throwable) {
                // Silent best effort; existing active copy stays untouched.
            } finally {
                syncRunning.set(false)
            }
        }, "couch-offline-sync").apply {
            priority = Thread.MIN_PRIORITY + 1
            isDaemon = true
        }.start()
    }

    private fun runSyncLocked(serverBaseUrl: String, loadedPageUrl: String) {
        val origin = KeepPlan.originOf(serverBaseUrl) ?: return
        val basePath = OfflinePagePlan.basePathOfUrl(loadedPageUrl)
        val manifestUrl = OfflinePagePlan.manifestUrl(serverBaseUrl, basePath)
        if (!UpdateVerifier.isAllowedUpdateUrl(serverBaseUrl, manifestUrl)) return

        val manifestText = fetchTextStrict(serverBaseUrl, manifestUrl, MAX_MANIFEST_BYTES) ?: return
        val manifest = OfflinePagePlan.parseManifest(manifestText) ?: return

        store.syncManifest(
            origin = origin,
            basePath = basePath,
            manifest = manifest,
            protectedDirName = { synchronized(visitLock) { visitActive?.dirName } },
            onActivated = { newActive ->
                synchronized(visitLock) {
                    cachedActive = newActive
                    cacheLoaded = true
                    visitActive?.dirName
                }
            },
        ) { relPath, destFile, expectedBytes ->
            val fileUrl = OfflinePagePlan.fileUrl(serverBaseUrl, basePath, relPath)
            downloadFileStrict(serverBaseUrl, fileUrl, destFile, expectedBytes)
        }
    }

    /**
     * Intercepts requests on phones/tablets (`WebViewClient.shouldInterceptRequest`, IO thread):
     * 1. `/kept/<name>` ALWAYS comes from the phone (strictly same-origin, flat registered names only).
     * 2. Offline page copy is served ONLY when the server cannot be reached (no connection, or no answer
     *    within 4 s for the first page), and then for all manifest files of that visit.
     * 3. `/api/...` stays unanswered (`null`) so the page knows it is offline and can detect recovery.
     */
    fun intercept(
        request: WebResourceRequest,
        allowedOrigin: String?,
        keepManager: KeepManager,
    ): WebResourceResponse? {
        val rawUrl = request.url?.toString() ?: return null
        val rawPath = try { URI(rawUrl).rawPath.orEmpty() } catch (_: Exception) { "" }

        // 1. `/kept/...` always comes from the phone, both online and offline.
        if (rawPath.startsWith("/kept/")) {
            return buildKeptResponse(request, rawUrl, allowedOrigin, keepManager)
        }

        // 2. Subresources of an offline visit always read from the pinned release of that visit.
        if (!request.isForMainFrame) {
            val pinned = synchronized(visitLock) {
                if (servingOfflineVisit) visitActive else null
            } ?: return null
            val route = OfflinePagePlan.classifyRequest(
                rawUrl = rawUrl,
                allowedOrigin = allowedOrigin,
                basePath = pinned.basePath,
                manifestPaths = pinned.filesByPath.keys,
            )
            return when (route) {
                OfflinePageRoute.Kept -> buildKeptResponse(request, rawUrl, allowedOrigin, keepManager)
                OfflinePageRoute.Api, OfflinePageRoute.Network -> null
                is OfflinePageRoute.PageFile -> {
                    val method = request.method?.uppercase(Locale.US) ?: "GET"
                    if (method != "GET" && method != "HEAD") return null
                    serveCachedPageFile(pinned, route.relativePath, request, isHead = method == "HEAD")
                }
            }
        }

        // 3. Main frame: check whether we have a verified cached copy for this server origin.
        val active = activeForOrigin(allowedOrigin)
        if (active == null) {
            resetVisitState()
            return null
        }

        val route = OfflinePagePlan.classifyRequest(
            rawUrl = rawUrl,
            allowedOrigin = allowedOrigin,
            basePath = active.basePath,
            manifestPaths = active.filesByPath.keys,
        )

        return when (route) {
            OfflinePageRoute.Kept -> buildKeptResponse(request, rawUrl, allowedOrigin, keepManager)
            OfflinePageRoute.Api -> null // Stays unanswered when offline so the page knows.
            OfflinePageRoute.Network -> {
                resetVisitState()
                null
            }
            is OfflinePageRoute.PageFile -> {
                val method = request.method?.uppercase(Locale.US) ?: "GET"
                if (method != "GET") {
                    resetVisitState()
                    return null
                }
                handleMainFrameWithOfflineFallback(request, rawUrl, allowedOrigin, keepManager)
            }
        }
    }

    private fun handleMainFrameWithOfflineFallback(
        request: WebResourceRequest,
        rawUrl: String,
        allowedOrigin: String?,
        keepManager: KeepManager,
    ): WebResourceResponse? {
        if (keepManager.networkMonitor.isOnlineNow()) {
            val live = fetchLiveMainPageWithinDeadline(
                rawUrl = rawUrl,
                allowedOrigin = allowedOrigin,
                requestHeaders = request.requestHeaders,
                timeoutMs = KeepPlan.OFFLINE_FIRST_PAGE_TIMEOUT_MS,
            )
            if (live != null) {
                resetVisitState()
                return live
            }
        }

        // Offline or server did not answer within 4 s: pin the current release under visitLock so sync cannot delete it.
        val (pinnedFile, relPath) = synchronized(visitLock) {
            val current = activeForOrigin(allowedOrigin)
            if (current == null) {
                servingOfflineVisit = false
                visitActive = null
                return null
            }
            val currentRoute = OfflinePagePlan.classifyRequest(
                rawUrl = rawUrl,
                allowedOrigin = allowedOrigin,
                basePath = current.basePath,
                manifestPaths = current.filesByPath.keys,
            ) as? OfflinePageRoute.PageFile
            val file = currentRoute?.let { store.resolveFile(current, it.relativePath) }
            if (file == null) {
                servingOfflineVisit = false
                visitActive = null
                return null
            }
            visitActive = current
            servingOfflineVisit = true
            file to currentRoute.relativePath
        }
        return buildFileResponse(pinnedFile, relPath, rangeHeader = null, isHead = false)
    }

    private fun serveCachedPageFile(
        active: ActiveOfflinePage,
        relativePath: String,
        request: WebResourceRequest,
        isHead: Boolean,
    ): WebResourceResponse? {
        val file = store.resolveFile(active, relativePath) ?: return null
        val rangeHeader = KeepHttp.headerIgnoreCase(request.requestHeaders, "Range")
        return buildFileResponse(file, relativePath, rangeHeader = rangeHeader, isHead = isHead)
    }

    private fun buildKeptResponse(
        request: WebResourceRequest,
        rawUrl: String,
        allowedOrigin: String?,
        keepManager: KeepManager,
    ): WebResourceResponse {
        val auth = KeepHttp.authorizeKeptRequest(
            rawUrl = rawUrl,
            method = request.method,
            requestHeaders = request.requestHeaders,
            allowedOrigin = allowedOrigin,
            allowedNames = keepManager.allowedAssetNames(),
        )
        return when (auth) {
            is KeptRequestAuth.Denied -> emptyResponse(auth.statusCode, auth.reason)
            is KeptRequestAuth.Allowed -> {
                val file = keepManager.resolveKeptAsset(auth.name)
                    ?: return emptyResponse(404, "Not Found")
                val rangeHeader = KeepHttp.headerIgnoreCase(request.requestHeaders, "Range")
                buildFileResponse(file, auth.name, rangeHeader = rangeHeader, isHead = auth.isHead)
            }
        }
    }

    private fun buildFileResponse(
        file: File,
        fileName: String,
        rangeHeader: String?,
        isHead: Boolean,
    ): WebResourceResponse {
        val opened = KeepHttp.openFileResponse(
            file = file,
            fileName = fileName,
            rangeHeader = rangeHeader,
            isHead = isHead,
        ) ?: return emptyResponse(404, "Not Found")
        return WebResourceResponse(
            opened.plan.mimeType,
            opened.plan.encoding,
            opened.plan.statusCode,
            opened.plan.reasonPhrase,
            opened.plan.headers,
            opened.stream,
        )
    }

    private fun emptyResponse(statusCode: Int, reason: String): WebResourceResponse {
        val headers = mapOf(
            "Content-Type" to "text/plain; charset=utf-8",
            "Content-Length" to "0",
            "Cache-Control" to "no-store",
        )
        return WebResourceResponse(
            "text/plain",
            "utf-8",
            statusCode,
            reason,
            headers,
            ByteArrayInputStream(ByteArray(0)),
        )
    }

    /**
     * Fetches the live main page directly within a strict total deadline (`4000 ms`).
     * Returns null on network error, timeout, or 5xx so the caller immediately falls back to the offline copy.
     */
    private fun fetchLiveMainPageWithinDeadline(
        rawUrl: String,
        allowedOrigin: String?,
        requestHeaders: Map<String, String>?,
        timeoutMs: Long,
    ): WebResourceResponse? {
        val deadline = SystemClock.elapsedRealtime() + timeoutMs
        var current = rawUrl
        val expectedOrigin = KeepPlan.originOf(allowedOrigin) ?: return null

        for (hop in 0..MAX_MAIN_REDIRECTS) {
            val remaining = (deadline - SystemClock.elapsedRealtime()).toInt()
            if (remaining <= 0) return null
            if (KeepPlan.originOf(current) != expectedOrigin) return null

            var conn: HttpURLConnection? = null
            try {
                conn = (URL(current).openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = remaining.coerceAtLeast(200)
                    readTimeout = remaining.coerceAtLeast(200)
                    instanceFollowRedirects = false
                    useCaches = false
                    val ua = KeepHttp.headerIgnoreCase(requestHeaders, "User-Agent")
                    if (!ua.isNullOrBlank()) setRequestProperty("User-Agent", ua)
                    val accept = KeepHttp.headerIgnoreCase(requestHeaders, "Accept")
                    if (!accept.isNullOrBlank()) setRequestProperty("Accept", accept)
                    val lang = KeepHttp.headerIgnoreCase(requestHeaders, "Accept-Language")
                    if (!lang.isNullOrBlank()) setRequestProperty("Accept-Language", lang)
                    val cookie = try { CookieManager.getInstance().getCookie(current) } catch (_: Exception) { null }
                    if (!cookie.isNullOrBlank()) setRequestProperty("Cookie", cookie)
                }

                val code = conn.responseCode
                if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
                    val location = conn.getHeaderField("Location") ?: return null
                    val nextUrl = URI(current).resolve(location.trim()).toString()
                    if (KeepPlan.originOf(nextUrl) != expectedOrigin) return null
                    current = nextUrl
                    continue
                }
                if (code >= 500 || code < 200) return null

                // Forward Set-Cookie headers back to WebView's CookieManager.
                conn.headerFields?.forEach { (name, values) ->
                    if (name != null && name.equals("Set-Cookie", ignoreCase = true) && values != null) {
                        for (v in values) {
                            try { CookieManager.getInstance().setCookie(current, v) } catch (_: Exception) { /* ignore */ }
                        }
                    }
                }

                val stream = if (code in 200..299) conn.inputStream else (conn.errorStream ?: conn.inputStream)
                val body = ByteArrayOutputStream()
                if (stream != null) {
                    stream.use { input ->
                        val buf = ByteArray(16 * 1024)
                        while (true) {
                            if (SystemClock.elapsedRealtime() > deadline) return null
                            val n = input.read(buf)
                            if (n < 0) break
                            if (body.size() + n > MAX_MAIN_PAGE_BYTES) return null
                            body.write(buf, 0, n)
                        }
                    }
                }

                val data = body.toByteArray()
                val rawCt = conn.contentType ?: "text/html; charset=utf-8"
                val mime = rawCt.substringBefore(';').trim().ifEmpty { "text/html" }
                val charsetMatch = Regex("(?i)charset=([^;\\s]+)").find(rawCt)
                val encoding = charsetMatch?.groupValues?.getOrNull(1)?.trim('"') ?: "utf-8"

                val respHeaders = LinkedHashMap<String, String>()
                conn.headerFields?.forEach { (k, vals) ->
                    if (k == null || vals.isNullOrEmpty()) return@forEach
                    val lower = k.lowercase(Locale.US)
                    if (lower == "content-encoding" || lower == "transfer-encoding" ||
                        lower == "content-length" || lower == "set-cookie"
                    ) {
                        return@forEach
                    }
                    respHeaders[k] = vals.joinToString(", ")
                }
                respHeaders["Content-Length"] = data.size.toString()

                val reason = conn.responseMessage?.takeIf { it.isNotBlank() } ?: "OK"
                return WebResourceResponse(
                    mime,
                    encoding,
                    code,
                    reason,
                    respHeaders,
                    ByteArrayInputStream(data),
                )
            } catch (_: Exception) {
                return null
            } finally {
                try { conn?.disconnect() } catch (_: Exception) { /* ignore */ }
            }
        }
        return null
    }

    private fun openStrictSameOrigin(serverBaseUrl: String, initialUrl: String): HttpURLConnection? {
        var current = initialUrl
        for (hop in 0..MAX_SYNC_REDIRECTS) {
            if (!UpdateVerifier.isAllowedUpdateUrl(serverBaseUrl, current)) return null
            val conn = try {
                (URL(current).openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = SYNC_TIMEOUT_MS
                    readTimeout = SYNC_TIMEOUT_MS
                    instanceFollowRedirects = false
                    useCaches = false
                }
            } catch (_: Exception) {
                return null
            }
            val code = try {
                conn.responseCode
            } catch (_: Exception) {
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                return null
            }
            if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
                val loc = conn.getHeaderField("Location")
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                if (loc.isNullOrBlank()) return null
                current = try { URI(current).resolve(loc.trim()).toString() } catch (_: Exception) { return null }
                continue
            }
            if (code != HttpURLConnection.HTTP_OK) {
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                return null
            }
            return conn
        }
        return null
    }

    private fun fetchTextStrict(serverBaseUrl: String, url: String, maxBytes: Int): String? {
        val conn = openStrictSameOrigin(serverBaseUrl, url) ?: return null
        return try {
            val out = ByteArrayOutputStream()
            conn.inputStream.use { input ->
                val buf = ByteArray(8 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    if (out.size() + n > maxBytes) return null
                    out.write(buf, 0, n)
                }
            }
            out.toString("UTF-8")
        } catch (_: Exception) {
            null
        } finally {
            try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
        }
    }

    private fun downloadFileStrict(
        serverBaseUrl: String,
        url: String,
        destFile: File,
        expectedBytes: Long,
    ): Boolean {
        val conn = openStrictSameOrigin(serverBaseUrl, url) ?: return false
        return try {
            var written = 0L
            conn.inputStream.use { input ->
                FileOutputStream(destFile).use { out ->
                    val buf = ByteArray(16 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        written += n.toLong()
                        if (written > expectedBytes) return false
                        out.write(buf, 0, n)
                    }
                    out.flush()
                }
            }
            written == expectedBytes
        } catch (_: Exception) {
            destFile.delete()
            false
        } finally {
            try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
        }
    }

    private companion object {
        const val SYNC_TIMEOUT_MS = 10_000
        const val MAX_SYNC_REDIRECTS = 5
        const val MAX_MAIN_REDIRECTS = 3
        const val MAX_MANIFEST_BYTES = 2 * 1024 * 1024
        const val MAX_MAIN_PAGE_BYTES = 5 * 1024 * 1024
    }
}
