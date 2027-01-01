package org.couch.shell

import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.URI
import java.security.MessageDigest
import java.util.Locale

data class OfflinePageEntry(
    val path: String,
    val bytes: Long,
    val sha256: String,
)

data class OfflinePageManifest(
    val release: String,
    val files: List<OfflinePageEntry>,
)

data class ActiveOfflinePage(
    val release: String,
    val origin: String,
    val basePath: String,
    val dirName: String,
    val filesByPath: Map<String, OfflinePageEntry>,
)

sealed class OfflinePageRoute {
    data object Kept : OfflinePageRoute()
    data object Api : OfflinePageRoute()
    data class PageFile(val relativePath: String) : OfflinePageRoute()
    data object Network : OfflinePageRoute()
}

/**
 * Pure-Kotlin rules for the cached offline copy of the Couch web page (`files.json`).
 * Zero Android or org.json imports so every parsing, routing, verification, and atomic swap rule
 * is verified by plain JVM unit tests.
 */
object OfflinePagePlan {

    const val MAX_SINGLE_FILE_BYTES = 32L * 1024L * 1024L
    const val MAX_TOTAL_BYTES = 128L * 1024L * 1024L
    const val MAX_FILE_COUNT = 1_000
    const val INDEX_FILE = "index.html"

    private val HEX_64 = Regex("^[0-9a-fA-F]{64}$")
    private val SAFE_SEGMENT = Regex("^[a-zA-Z0-9._-]+$")
    private val SAFE_DIR_NAME = Regex("^[a-zA-Z0-9._-]{1,80}$")

    /**
     * Parses `files.json`: an object carrying the release number (`release`, `version`, `build`, or `number`)
     * and `files` (`[{"path", "bytes", "sha256"}]`).
     * Returns null if malformed, unsafe, missing the page itself (`/` or `index.html`), or exceeding bounds.
     */
    fun parseManifest(jsonText: String?): OfflinePageManifest? {
        val obj = KeepJson.parseObjectOrNull(jsonText) ?: return null
        val release = extractRelease(obj) ?: return null
        val rawFiles = KeepJson.asArray(obj["files"]) ?: return null
        if (rawFiles.isEmpty() || rawFiles.size > MAX_FILE_COUNT) return null

        val seen = HashSet<String>(rawFiles.size)
        val entries = ArrayList<OfflinePageEntry>(rawFiles.size)
        var totalBytes = 0L

        for (item in rawFiles) {
            val fm = KeepJson.asObject(item) ?: return null
            val rawPath = KeepJson.asString(fm["path"]) ?: return null
            val normalizedPath = manifestPath(rawPath) ?: return null
            if (!seen.add(normalizedPath)) return null

            val bytes = KeepJson.asLong(fm["bytes"]) ?: return null
            if (bytes < 0L || bytes > MAX_SINGLE_FILE_BYTES) return null
            totalBytes += bytes
            if (totalBytes > MAX_TOTAL_BYTES) return null

            val sha = KeepJson.asString(fm["sha256"])?.trim()?.lowercase(Locale.US).orEmpty()
            if (!HEX_64.matches(sha)) return null

            entries.add(OfflinePageEntry(normalizedPath, bytes, sha))
        }

        if (INDEX_FILE !in seen) return null
        return OfflinePageManifest(release = release, files = entries)
    }

    private fun extractRelease(obj: Map<String, Any?>): String? {
        val keys = arrayOf("release", "version", "build", "number")
        for (k in keys) {
            val v = obj[k] ?: continue
            val s = when (v) {
                is String -> v.trim()
                is Long -> v.toString()
                is Int -> v.toString()
                is Double -> if (v.isFinite() && v.toLong().toDouble() == v) v.toLong().toString() else ""
                else -> ""
            }
            if (s.isNotEmpty() && s.length <= 120) return s
        }
        return null
    }

    /** The page itself stands in the list as the address everybody opens, `/`. On the phone it is the file `index.html`. */
    private fun manifestPath(rawPath: String): String? =
        if (rawPath.trim() == "/") INDEX_FILE else normalizeRelativePath(rawPath)

    /**
     * Validates and normalizes a manifest relative path (stripping a single leading `/`).
     * Rejects traversal (`..`, `.`), backslashes, query/fragment, control chars, `/api/`, and `/kept/`.
     */
    fun normalizeRelativePath(rawPath: String?): String? {
        val trimmed = rawPath?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 240) return null
        if (trimmed.contains('\\') || trimmed.contains('?') || trimmed.contains('#') || trimmed.contains(':')) {
            return null
        }
        val stripped = if (trimmed.startsWith("/")) trimmed.substring(1) else trimmed
        if (stripped.isEmpty() || stripped.startsWith("/") || stripped.endsWith("/")) return null
        val segments = stripped.split('/')
        for (seg in segments) {
            if (seg.isEmpty() || seg == "." || seg == ".." || seg.contains("..")) return null
            if (!SAFE_SEGMENT.matches(seg)) return null
        }
        val first = segments[0].lowercase(Locale.US)
        if (first == "api" || first == "kept") return null
        return segments.joinToString("/")
    }

    fun isSafeRelativePath(path: String?): Boolean = normalizeRelativePath(path) != null

    /** Normalizes the page base path (`""` for `/` or `"/t56"` for `/t56/`). */
    fun normalizeBasePath(rawBasePath: String?): String {
        val trimmed = rawBasePath?.trim().orEmpty().trimEnd('/')
        if (trimmed.isEmpty()) return ""
        return if (trimmed.startsWith("/")) trimmed else "/$trimmed"
    }

    fun basePathOfUrl(url: String?): String {
        if (url.isNullOrBlank()) return ""
        return try {
            val rawPath = URI(url.trim()).rawPath.orEmpty()
            if (rawPath == "/t56" || rawPath.startsWith("/t56/")) "/t56" else ""
        } catch (_: Exception) {
            ""
        }
    }

    fun manifestUrl(serverBaseUrl: String, basePath: String): String {
        val cleanServer = serverBaseUrl.trim().trimEnd('/')
        val cleanBase = normalizeBasePath(basePath)
        return "$cleanServer$cleanBase/files.json"
    }

    fun fileUrl(serverBaseUrl: String, basePath: String, relativePath: String): String {
        val cleanServer = serverBaseUrl.trim().trimEnd('/')
        val cleanBase = normalizeBasePath(basePath)
        return if (relativePath == INDEX_FILE) "$cleanServer$cleanBase/" else "$cleanServer$cleanBase/$relativePath"
    }

    /**
     * Decides how `shouldInterceptRequest` routes a request on the phone:
     * - Foreign origin -> `Network`
     * - `/kept/...` -> `Kept` (always served from phone)
     * - `/api` or `/api/...` -> `Api` (never served from cache; stays unanswered offline so the page knows)
     * - Static file listed in `manifestPaths` (including `/` -> `index.html`) -> `PageFile`
     * - Anything else -> `Network`
     */
    fun classifyRequest(
        rawUrl: String?,
        allowedOrigin: String?,
        basePath: String,
        manifestPaths: Set<String>,
    ): OfflinePageRoute {
        val expectedOrigin = KeepPlan.originOf(allowedOrigin) ?: return OfflinePageRoute.Network
        val reqOrigin = KeepPlan.originOf(rawUrl) ?: return OfflinePageRoute.Network
        if (reqOrigin != expectedOrigin) return OfflinePageRoute.Network

        val rawPath = try {
            URI(rawUrl!!.trim()).rawPath.orEmpty()
        } catch (_: Exception) {
            return OfflinePageRoute.Network
        }

        if (rawPath.startsWith("/kept/")) return OfflinePageRoute.Kept
        if (rawPath == "/api" || rawPath.startsWith("/api/")) return OfflinePageRoute.Api

        val cleanBase = normalizeBasePath(basePath)
        val withinBase = if (cleanBase.isEmpty()) {
            rawPath
        } else if (rawPath == cleanBase || rawPath == "$cleanBase/") {
            "/"
        } else if (rawPath.startsWith("$cleanBase/")) {
            rawPath.substring(cleanBase.length)
        } else {
            return OfflinePageRoute.Network
        }

        val candidate = if (withinBase.isEmpty() || withinBase == "/") {
            INDEX_FILE
        } else {
            normalizeRelativePath(withinBase) ?: return OfflinePageRoute.Network
        }
        return if (candidate in manifestPaths) {
            OfflinePageRoute.PageFile(candidate)
        } else {
            OfflinePageRoute.Network
        }
    }

    fun isValidDirName(name: String?): Boolean =
        !name.isNullOrEmpty() && !name.contains("..") && SAFE_DIR_NAME.matches(name)

    fun verifyFile(file: File, expectedBytes: Long, expectedSha256: String): Boolean {
        if (!file.isFile || file.length() != expectedBytes) return false
        if (!HEX_64.matches(expectedSha256)) return false
        val actual = computeSha256(file) ?: return false
        return actual.equals(expectedSha256, ignoreCase = true)
    }

    fun computeSha256(file: File): String? {
        return try {
            val digest = MessageDigest.getInstance("SHA-256")
            FileInputStream(file).use { input ->
                val buf = ByteArray(16 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    digest.update(buf, 0, n)
                }
            }
            val bytes = digest.digest()
            val sb = StringBuilder(bytes.size * 2)
            for (b in bytes) sb.append(String.format(Locale.US, "%02x", b))
            sb.toString()
        } catch (_: Exception) {
            null
        }
    }
}

/**
 * Pure JVM disk store for atomic staging, verification, reuse, and activation of offline page releases.
 * Layout under `rootDir`:
 *   - `active.json`       (atomically swapped pointer to the currently verified release)
 *   - `releases/<dir>/`   (verified release files)
 *   - `staging_<id>/`     (temporary staging directory, deleted on failure or moved into `releases/`)
 */
class OfflinePageFiles(private val rootDir: File) {

    private val activePointerFile = File(rootDir, "active.json")
    private val releasesDir = File(rootDir, "releases")

    /** Loads the currently active verified release metadata, or null if none exists or pointer is corrupt. */
    fun loadActive(): ActiveOfflinePage? {
        if (!activePointerFile.isFile) return null
        val text = try {
            activePointerFile.readText(Charsets.UTF_8)
        } catch (_: Exception) {
            return null
        }
        val obj = KeepJson.parseObjectOrNull(text) ?: return null
        val release = KeepJson.asString(obj["release"])?.trim().orEmpty()
        val origin = KeepPlan.originOf(KeepJson.asString(obj["origin"])) ?: return null
        val basePath = OfflinePagePlan.normalizeBasePath(KeepJson.asString(obj["base_path"]))
        val dirName = KeepJson.asString(obj["dir"])?.trim().orEmpty()
        if (release.isEmpty() || !OfflinePagePlan.isValidDirName(dirName)) return null
        val dir = File(releasesDir, dirName)
        if (!dir.isDirectory) return null

        val rawFiles = KeepJson.asArray(obj["files"]) ?: return null
        val map = LinkedHashMap<String, OfflinePageEntry>(rawFiles.size)
        for (item in rawFiles) {
            val fm = KeepJson.asObject(item) ?: return null
            val path = OfflinePagePlan.normalizeRelativePath(KeepJson.asString(fm["path"])) ?: return null
            val bytes = KeepJson.asLong(fm["bytes"]) ?: return null
            val sha = KeepJson.asString(fm["sha256"])?.trim()?.lowercase(Locale.US).orEmpty()
            if (bytes < 0L || sha.length != 64) return null
            map[path] = OfflinePageEntry(path, bytes, sha)
        }
        if (OfflinePagePlan.INDEX_FILE !in map) return null
        return ActiveOfflinePage(release, origin, basePath, dirName, map)
    }

    /** Resolves an entry inside `active` to its real local File, checking existence and size. */
    fun resolveFile(active: ActiveOfflinePage, relativePath: String): File? {
        val entry = active.filesByPath[relativePath] ?: return null
        if (!OfflinePagePlan.isSafeRelativePath(relativePath)) return null
        val releaseDir = File(releasesDir, active.dirName)
        val file = File(releaseDir, relativePath)
        return if (file.isFile && file.length() == entry.bytes) file else null
    }

    /** Checks whether every file of `active` still exists on disk with its expected byte length. */
    fun isActiveIntact(active: ActiveOfflinePage): Boolean {
        for (entry in active.filesByPath.values) {
            if (resolveFile(active, entry.path) == null) return false
        }
        return true
    }

    /**
     * Stages `manifest`, reusing any unchanged verified files from the existing active copy,
     * downloading only what is new via `fetchFile`, verifying EVERY file's exact size and SHA-256,
     * and atomically activating the new copy ONLY when every single file passes verification.
     *
     * Returns true if the active copy now matches `manifest` (either already active or newly swapped).
     */
    fun syncManifest(
        origin: String,
        basePath: String,
        manifest: OfflinePageManifest,
        fetchFile: (relativePath: String, destFile: File, expectedBytes: Long) -> Boolean,
    ): Boolean = syncManifest(
        origin = origin,
        basePath = basePath,
        manifest = manifest,
        protectedDirName = { null },
        onActivated = null,
        fetchFile = fetchFile,
    )

    fun syncManifest(
        origin: String,
        basePath: String,
        manifest: OfflinePageManifest,
        protectedDirName: () -> String?,
        onActivated: ((ActiveOfflinePage) -> String?)?,
        fetchFile: (relativePath: String, destFile: File, expectedBytes: Long) -> Boolean,
    ): Boolean {
        val normOrigin = KeepPlan.originOf(origin) ?: return false
        val normBase = OfflinePagePlan.normalizeBasePath(basePath)
        val current = loadActive()
        if (current != null &&
            current.origin == normOrigin &&
            current.basePath == normBase &&
            current.release == manifest.release &&
            isActiveIntact(current)
        ) {
            // Clean up any previously pinned release directory once no offline visit needs it.
            cleanupOldDirectories(keepReleaseDirName = current.dirName, protectedDirName = protectedDirName())
            return true
        }

        if (!rootDir.exists()) rootDir.mkdirs()
        if (!releasesDir.exists()) releasesDir.mkdirs()

        val hashPrefix = KeepPlan.sha256Hex(
            "$normOrigin|$normBase|${manifest.release}|${System.nanoTime()}".toByteArray(Charsets.UTF_8),
        ).substring(0, 12)
        val dirName = "rel-$hashPrefix"
        val stagingDir = File(rootDir, "staging-$hashPrefix")
        deleteRecursively(stagingDir)
        if (!stagingDir.mkdirs()) return false

        try {
            val currentDir = if (current != null && current.origin == normOrigin && current.basePath == normBase) {
                File(releasesDir, current.dirName)
            } else {
                null
            }

            // 1. Reuse already-verified unchanged files or fetch new ones into staging.
            for (entry in manifest.files) {
                val dest = File(stagingDir, entry.path)
                dest.parentFile?.mkdirs()

                val reusable = currentDir?.let { File(it, entry.path) }
                val reused = reusable != null &&
                    OfflinePagePlan.verifyFile(reusable, entry.bytes, entry.sha256) &&
                    copyFile(reusable, dest)

                if (!reused) {
                    dest.delete()
                    val ok = try {
                        fetchFile(entry.path, dest, entry.bytes)
                    } catch (_: Exception) {
                        false
                    }
                    if (!ok) return false
                }

                // Verify each file immediately after staging.
                if (!OfflinePagePlan.verifyFile(dest, entry.bytes, entry.sha256)) {
                    return false
                }
            }

            // 2. Final full check of every file in staging before activation.
            for (entry in manifest.files) {
                val staged = File(stagingDir, entry.path)
                if (!OfflinePagePlan.verifyFile(staged, entry.bytes, entry.sha256)) {
                    return false
                }
            }

            // 3. Move verified staging dir into releases/<dirName> and atomically swap active.json.
            val targetReleaseDir = File(releasesDir, dirName)
            deleteRecursively(targetReleaseDir)
            if (!stagingDir.renameTo(targetReleaseDir)) {
                return false
            }

            val saved = writeActivePointer(
                release = manifest.release,
                origin = normOrigin,
                basePath = normBase,
                dirName = dirName,
                files = manifest.files,
            )
            if (!saved) {
                deleteRecursively(targetReleaseDir)
                return false
            }

            val filesByPath = LinkedHashMap<String, OfflinePageEntry>(manifest.files.size)
            for (entry in manifest.files) filesByPath[entry.path] = entry
            val newActive = ActiveOfflinePage(manifest.release, normOrigin, normBase, dirName, filesByPath)

            // Swap live cache before cleanup so an active offline visit's pinned directory stays untouched.
            val pinnedDir = onActivated?.invoke(newActive) ?: protectedDirName()

            // 4. Clean up superseded release dirs (except any pinned visit) and stale staging dirs.
            cleanupOldDirectories(keepReleaseDirName = dirName, protectedDirName = pinnedDir)
            return true
        } finally {
            if (stagingDir.exists()) {
                deleteRecursively(stagingDir)
            }
        }
    }

    private fun writeActivePointer(
        release: String,
        origin: String,
        basePath: String,
        dirName: String,
        files: List<OfflinePageEntry>,
    ): Boolean {
        val tmp = File(rootDir, "active.json.tmp")
        return try {
            val fileMaps = ArrayList<Map<String, Any?>>(files.size)
            for (f in files) {
                val m = LinkedHashMap<String, Any?>(3)
                m["path"] = f.path
                m["bytes"] = f.bytes
                m["sha256"] = f.sha256
                fileMaps.add(m)
            }
            val payload = LinkedHashMap<String, Any?>(5)
            payload["release"] = release
            payload["origin"] = origin
            payload["base_path"] = basePath
            payload["dir"] = dirName
            payload["files"] = fileMaps

            val bytes = KeepJson.stringify(payload).toByteArray(Charsets.UTF_8)
            FileOutputStream(tmp).use { fos ->
                fos.write(bytes)
                fos.flush()
                try {
                    fos.fd.sync()
                } catch (_: Throwable) { /* ignore */ }
            }
            KeptStore.atomicReplace(tmp, activePointerFile)
        } catch (_: Throwable) {
            try { tmp.delete() } catch (_: Throwable) { /* ignore */ }
            false
        }
    }

    private fun cleanupOldDirectories(keepReleaseDirName: String, protectedDirName: String? = null) {
        releasesDir.listFiles()?.forEach { child ->
            if (child.name != keepReleaseDirName && child.name != protectedDirName) {
                deleteRecursively(child)
            }
        }
        rootDir.listFiles()?.forEach { child ->
            if (child.isDirectory && child.name.startsWith("staging-")) {
                deleteRecursively(child)
            }
        }
    }

    private fun copyFile(src: File, dst: File): Boolean {
        return try {
            FileInputStream(src).use { input ->
                FileOutputStream(dst).use { out ->
                    val buf = ByteArray(16 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n <= 0) break
                        out.write(buf, 0, n)
                    }
                    out.flush()
                }
            }
            true
        } catch (_: Exception) {
            dst.delete()
            false
        }
    }

    private fun deleteRecursively(target: File) {
        if (!target.exists()) return
        if (target.isDirectory) {
            target.listFiles()?.forEach { deleteRecursively(it) }
        }
        target.delete()
    }
}
