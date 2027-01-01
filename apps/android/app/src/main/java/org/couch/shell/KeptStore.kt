package org.couch.shell

import java.io.BufferedReader
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStreamReader

data class KeepWordSpec(
    val language: String,
    val label: String,
    val url: String,
    val headers: Map<String, String> = emptyMap(),
)

data class KeptLocalWord(
    val language: String,
    val label: String,
    val fileName: String,
)

data class KeepRequest(
    val key: String,
    val url: String,
    val bytes: Long,
    val file: String,
    val title: String,
    val line: String,
    val pictureUrl: String?,
    val wideUrl: String?,
    val lengthMs: Long,
    val parts: Any?,
    val words: List<KeepWordSpec>,
    val info: Map<String, Any?>,
)

data class KeptRecord @JvmOverloads constructor(
    val key: String,
    val file: String,
    val state: KeepState,
    val url: String,
    val bytes: Long,
    val got: Long,
    val addedMs: Long,
    val allowMetered: Boolean,
    val title: String,
    val line: String,
    val lengthMs: Long,
    val parts: Any?,
    val info: Map<String, Any?>,
    val mediaUri: String?,
    val displayName: String?,
    val mimeType: String?,
    val pictureUrl: String?,
    val wideUrl: String?,
    val wordsSpec: List<KeepWordSpec>,
    val assetsDone: Boolean,
    val pictureFile: String?,
    val wideFile: String?,
    val wordsFiles: List<KeptLocalWord>,
    val sizeResets: Int = 0,
) {
    fun allLocalAssetNames(): List<String> {
        val out = ArrayList<String>(2 + wordsFiles.size)
        pictureFile?.takeIf { KeepPlan.isValidKeptName(it) }?.let(out::add)
        wideFile?.takeIf { KeepPlan.isValidKeptName(it) }?.let(out::add)
        for (w in wordsFiles) {
            if (KeepPlan.isValidKeptName(w.fileName)) out.add(w.fileName)
        }
        return out
    }
}

data class PrunePlan(
    val removedKeys: List<String>,
    val removedEvents: List<String>,
    val candidateAssets: List<String>,
)

/**
 * Pure-Kotlin serializer, parser, and crash-safe line-per-entry file store for `kept.json`.
 *
 * File format is a valid JSON array with one compact single-line JSON object per entry:
 *   [
 *   {"key":"..."},
 *   {"key":"..."}
 *   ]
 * Written whole to a temporary sibling file, fsynced, and swapped into place atomically.
 * Read line by line so one corrupted line never loses any other kept film or episode.
 */
object KeptStore {

    fun parseKeepRequest(jsonText: String?, serverBaseUrl: String?): KeepRequest? {
        val obj = KeepJson.parseObjectOrNull(jsonText) ?: return null
        val key = KeepJson.asString(obj["key"])?.trim().orEmpty()
        if (key.isEmpty() || key.length > 200) return null

        val url = KeepJson.asString(obj["url"])?.trim().orEmpty()
        if (!KeepPlan.isAllowedKeepUrl(url, serverBaseUrl)) return null

        val bytes = (KeepJson.asLong(obj["bytes"]) ?: 0L).coerceAtLeast(0L)
        val file = KeepJson.asString(obj["file"])?.trim().orEmpty()
        val title = KeepJson.asString(obj["title"])?.trim().orEmpty()
        val line = KeepJson.asString(obj["line"])?.trim().orEmpty()
        val pictureUrl = KeepJson.asString(obj["picture"])?.trim()?.takeIf { it.isNotEmpty() }
        val wideUrl = KeepJson.asString(obj["wide"])?.trim()?.takeIf { it.isNotEmpty() }
        val lengthMs = (KeepJson.asLong(obj["length_ms"]) ?: 0L).coerceAtLeast(0L)
        val parts = obj["parts"]
        val info = KeepJson.asObject(obj["info"]) ?: emptyMap()

        val words = ArrayList<KeepWordSpec>()
        val rawWords = KeepJson.asArray(obj["words"])
        if (rawWords != null) {
            for (entry in rawWords) {
                val wObj = KeepJson.asObject(entry) ?: continue
                val wUrl = KeepJson.asString(wObj["url"])?.trim().orEmpty()
                if (wUrl.isEmpty()) continue
                val lang = KeepJson.asString(wObj["language"])?.trim().orEmpty()
                val label = KeepJson.asString(wObj["label"])?.trim().orEmpty()
                val rawHeaders = KeepJson.asObject(wObj["headers"])
                val hdrs = LinkedHashMap<String, String>()
                if (rawHeaders != null) {
                    for ((hk, hv) in rawHeaders) {
                        val sv = KeepJson.asString(hv) ?: continue
                        hdrs[hk] = sv
                    }
                }
                words.add(
                    KeepWordSpec(
                        language = lang,
                        label = label.ifEmpty { lang },
                        url = wUrl,
                        headers = KeepPlan.filterSafeHeaders(hdrs),
                    ),
                )
            }
        }

        return KeepRequest(
            key = key,
            url = url,
            bytes = bytes,
            file = file,
            title = title,
            line = line,
            pictureUrl = pictureUrl,
            wideUrl = wideUrl,
            lengthMs = lengthMs,
            parts = parts,
            words = words,
            info = info,
        )
    }

    fun yearFromInfo(info: Map<String, Any?>): Int? {
        val raw = info["year"] ?: return null
        val n = when (raw) {
            is Number -> raw.toInt()
            is String -> raw.trim().toIntOrNull()
            else -> null
        }
        return n?.takeIf { it in 1888..2199 }
    }

    /**
     * Public wire representation handed to JS by `kept()` and the `kept` event.
     * Never exposes secret remote URLs, headers, or internal MediaStore/file paths.
     */
    fun toWireMap(record: KeptRecord, overrideGot: Long? = null): Map<String, Any?> {
        val reportedGot = when {
            record.state == KeepState.DONE && record.bytes > 0L -> record.bytes
            overrideGot != null -> {
                val g = overrideGot.coerceAtLeast(record.got)
                if (record.bytes > 0L) g.coerceAtMost(record.bytes) else g
            }
            else -> record.got
        }
        val wordsArr = ArrayList<Map<String, Any?>>(record.wordsFiles.size)
        for (w in record.wordsFiles) {
            if (!KeepPlan.isValidKeptName(w.fileName)) continue
            val m = LinkedHashMap<String, Any?>(3)
            m["language"] = w.language
            m["label"] = w.label
            m["url"] = "/kept/${w.fileName}"
            wordsArr.add(m)
        }
        val out = LinkedHashMap<String, Any?>(12)
        out["key"] = record.key
        out["file"] = record.file
        out["state"] = record.state.wire
        out["bytes"] = record.bytes
        out["got"] = reportedGot
        out["added_ms"] = record.addedMs
        out["info"] = record.info
        out["picture"] = record.pictureFile?.takeIf { KeepPlan.isValidKeptName(it) }?.let { "/kept/$it" }
        out["wide"] = record.wideFile?.takeIf { KeepPlan.isValidKeptName(it) }?.let { "/kept/$it" }
        out["words"] = wordsArr
        if (record.lengthMs > 0L) {
            out["length_ms"] = record.lengthMs
        }
        if (record.parts != null) {
            out["parts"] = record.parts
        }
        return out
    }

    fun toWireJson(record: KeptRecord, overrideGot: Long? = null): String =
        KeepJson.stringify(toWireMap(record, overrideGot))

    fun toWireListJson(records: List<KeptRecord>, liveGotByKey: Map<String, Long> = emptyMap()): String {
        val list = ArrayList<Map<String, Any?>>(records.size)
        for (rec in records) {
            list.add(toWireMap(rec, liveGotByKey[rec.key]))
        }
        return KeepJson.stringify(list)
    }

    /** Event sent to the page when a film is removed outside its own request (Gallery delete or the notification Stop button). */
    fun removedEventJson(key: String): String =
        KeepJson.stringify(mapOf("key" to key, "state" to "removed"))

    /** Plans which finished records to remove and which `removed` events to send. Only confirmed `MISSING` is pruned. */
    fun planMissingPrune(
        records: Collection<KeptRecord>,
        presenceOf: (KeptRecord) -> VideoPresence,
    ): PrunePlan {
        val keys = ArrayList<String>()
        val events = ArrayList<String>()
        val assets = ArrayList<String>()
        for (rec in records) {
            if (rec.state != KeepState.DONE) continue
            if (!KeepPlan.shouldPruneVideo(presenceOf(rec))) continue
            keys.add(rec.key)
            events.add(removedEventJson(rec.key))
            assets.addAll(rec.allLocalAssetNames())
        }
        return PrunePlan(keys, events, assets)
    }

    fun serializeRecordLine(record: KeptRecord): String {
        val m = LinkedHashMap<String, Any?>(24)
        m["key"] = record.key
        m["file"] = record.file
        m["state"] = record.state.wire
        m["url"] = record.url
        m["bytes"] = record.bytes
        m["got"] = record.got
        m["added_ms"] = record.addedMs
        m["allow_metered"] = record.allowMetered
        m["title"] = record.title
        m["line"] = record.line
        m["length_ms"] = record.lengthMs
        if (record.parts != null) m["parts"] = record.parts
        m["info"] = record.info
        if (record.mediaUri != null) m["media_uri"] = record.mediaUri
        if (record.displayName != null) m["display_name"] = record.displayName
        if (record.mimeType != null) m["mime_type"] = record.mimeType
        if (record.pictureUrl != null) m["picture_url"] = record.pictureUrl
        if (record.wideUrl != null) m["wide_url"] = record.wideUrl
        if (record.wordsSpec.isNotEmpty()) {
            val specs = ArrayList<Map<String, Any?>>(record.wordsSpec.size)
            for (ws in record.wordsSpec) {
                val wm = LinkedHashMap<String, Any?>(4)
                wm["language"] = ws.language
                wm["label"] = ws.label
                wm["url"] = ws.url
                if (ws.headers.isNotEmpty()) wm["headers"] = ws.headers
                specs.add(wm)
            }
            m["words_spec"] = specs
        }
        m["assets_done"] = record.assetsDone
        if (record.pictureFile != null) m["picture_file"] = record.pictureFile
        if (record.wideFile != null) m["wide_file"] = record.wideFile
        if (record.wordsFiles.isNotEmpty()) {
            val locals = ArrayList<Map<String, Any?>>(record.wordsFiles.size)
            for (wf in record.wordsFiles) {
                val wm = LinkedHashMap<String, Any?>(3)
                wm["language"] = wf.language
                wm["label"] = wf.label
                wm["file"] = wf.fileName
                locals.add(wm)
            }
            m["words_files"] = locals
        }
        if (record.sizeResets > 0) m["size_resets"] = record.sizeResets
        return KeepJson.stringify(m)
    }

    fun parseRecordLine(rawLine: String): KeptRecord? {
        val trimmed = rawLine.trim().removeSuffix(",").trim()
        if (trimmed.isEmpty() || trimmed == "[" || trimmed == "]") return null
        val obj = KeepJson.parseObjectOrNull(trimmed) ?: return null
        return parseRecordObject(obj)
    }

    private fun parseRecordObject(obj: Map<String, Any?>): KeptRecord? {
        val key = KeepJson.asString(obj["key"])?.trim().orEmpty()
        if (key.isEmpty()) return null
        val state = KeepState.fromWire(KeepJson.asString(obj["state"])) ?: return null
        val file = KeepJson.asString(obj["file"])?.trim().orEmpty()
        val url = KeepJson.asString(obj["url"])?.trim().orEmpty()
        val bytes = (KeepJson.asLong(obj["bytes"]) ?: 0L).coerceAtLeast(0L)
        val rawGot = (KeepJson.asLong(obj["got"]) ?: 0L).coerceAtLeast(0L)
        val got = if (bytes > 0L) rawGot.coerceAtMost(bytes) else rawGot
        val addedMs = (KeepJson.asLong(obj["added_ms"]) ?: 0L).coerceAtLeast(0L)
        val allowMetered = KeepJson.asBoolean(obj["allow_metered"]) ?: false
        val title = KeepJson.asString(obj["title"])?.trim().orEmpty()
        val line = KeepJson.asString(obj["line"])?.trim().orEmpty()
        val lengthMs = (KeepJson.asLong(obj["length_ms"]) ?: 0L).coerceAtLeast(0L)
        val parts = obj["parts"]
        val info = KeepJson.asObject(obj["info"]) ?: emptyMap()
        val mediaUri = KeepJson.asString(obj["media_uri"])?.trim()?.takeIf { it.isNotEmpty() }
        val displayName = KeepJson.asString(obj["display_name"])?.trim()?.takeIf { it.isNotEmpty() }
        val mimeType = KeepJson.asString(obj["mime_type"])?.trim()?.takeIf { it.isNotEmpty() }
        val pictureUrl = KeepJson.asString(obj["picture_url"])?.trim()?.takeIf { it.isNotEmpty() }
        val wideUrl = KeepJson.asString(obj["wide_url"])?.trim()?.takeIf { it.isNotEmpty() }
        val assetsDone = KeepJson.asBoolean(obj["assets_done"]) ?: false
        val pictureFile = KeepJson.asString(obj["picture_file"])?.trim()?.takeIf { KeepPlan.isValidKeptName(it) }
        val wideFile = KeepJson.asString(obj["wide_file"])?.trim()?.takeIf { KeepPlan.isValidKeptName(it) }

        val wordsSpec = ArrayList<KeepWordSpec>()
        val rawSpecs = KeepJson.asArray(obj["words_spec"])
        if (rawSpecs != null) {
            for (item in rawSpecs) {
                val wm = KeepJson.asObject(item) ?: continue
                val wUrl = KeepJson.asString(wm["url"])?.trim().orEmpty()
                if (wUrl.isEmpty()) continue
                val lang = KeepJson.asString(wm["language"])?.trim().orEmpty()
                val label = KeepJson.asString(wm["label"])?.trim().orEmpty()
                val rawH = KeepJson.asObject(wm["headers"])
                val hdrs = LinkedHashMap<String, String>()
                if (rawH != null) {
                    for ((hk, hv) in rawH) {
                        val sv = KeepJson.asString(hv) ?: continue
                        hdrs[hk] = sv
                    }
                }
                wordsSpec.add(KeepWordSpec(lang, label.ifEmpty { lang }, wUrl, KeepPlan.filterSafeHeaders(hdrs)))
            }
        }

        val wordsFiles = ArrayList<KeptLocalWord>()
        val rawLocals = KeepJson.asArray(obj["words_files"])
        if (rawLocals != null) {
            for (item in rawLocals) {
                val wm = KeepJson.asObject(item) ?: continue
                val fn = KeepJson.asString(wm["file"])?.trim().orEmpty()
                if (!KeepPlan.isValidKeptName(fn)) continue
                val lang = KeepJson.asString(wm["language"])?.trim().orEmpty()
                val label = KeepJson.asString(wm["label"])?.trim().orEmpty()
                wordsFiles.add(KeptLocalWord(lang, label.ifEmpty { lang }, fn))
            }
        }

        val sizeResets = (KeepJson.asLong(obj["size_resets"]) ?: 0L).coerceAtLeast(0L).toInt()

        return KeptRecord(
            key = key,
            file = file,
            state = state,
            url = url,
            bytes = bytes,
            got = got,
            addedMs = addedMs,
            allowMetered = allowMetered,
            title = title,
            line = line,
            lengthMs = lengthMs,
            parts = parts,
            info = info,
            mediaUri = mediaUri,
            displayName = displayName,
            mimeType = mimeType,
            pictureUrl = pictureUrl,
            wideUrl = wideUrl,
            wordsSpec = wordsSpec,
            assetsDone = assetsDone,
            pictureFile = pictureFile,
            wideFile = wideFile,
            wordsFiles = wordsFiles,
            sizeResets = sizeResets,
        )
    }

    /**
     * Reads `kept.json` line by line so one corrupted line never loses any of the other entries.
     * Also handles a compact single-line JSON array if written externally.
     */
    fun readFile(file: File): List<KeptRecord> {
        if (!file.isFile) return emptyList()
        val byKey = LinkedHashMap<String, KeptRecord>()
        val rawLines = ArrayList<String>()
        try {
            BufferedReader(InputStreamReader(FileInputStream(file), Charsets.UTF_8)).use { br ->
                while (true) {
                    val line = br.readLine() ?: break
                    rawLines.add(line)
                    val rec = parseRecordLine(line)
                    if (rec != null) {
                        byKey[rec.key] = rec
                    }
                }
            }
        } catch (_: Exception) {
            // Return whatever valid records were recovered before I/O failure.
        }

        if (byKey.isEmpty() && rawLines.isNotEmpty()) {
            // Fallback: single-line JSON array `[ {...}, {...} ]`
            val whole = rawLines.joinToString("\n").trim()
            val arr = try { KeepJson.parse(whole) as? List<*> } catch (_: Exception) { null }
            if (arr != null) {
                for (elem in arr) {
                    val obj = KeepJson.asObject(elem) ?: continue
                    val rec = parseRecordObject(obj) ?: continue
                    byKey[rec.key] = rec
                }
            }
        }
        return ArrayList(byKey.values)
    }

    /**
     * Writes `kept.json` whole to a sibling `.tmp` file, fsyncs it, and swaps it in place with `renameTo`.
     * Uses POSIX `rename(2)` directly so API 24-25 never hits missing `java.nio.file` classes, and never crashes.
     */
    fun writeFile(file: File, records: List<KeptRecord>): Boolean {
        val parent = file.parentFile
        val tmp = File(parent, "${file.name}.tmp")
        return try {
            if (parent != null && !parent.exists()) {
                parent.mkdirs()
            }
            val sb = StringBuilder(records.size * 256 + 8)
            sb.append("[\n")
            for (i in records.indices) {
                sb.append(serializeRecordLine(records[i]))
                if (i + 1 < records.size) sb.append(',')
                sb.append('\n')
            }
            sb.append("]\n")
            val bytes = sb.toString().toByteArray(Charsets.UTF_8)

            FileOutputStream(tmp).use { fos ->
                fos.write(bytes)
                fos.flush()
                try {
                    fos.fd.sync()
                } catch (_: Throwable) {
                    // Best effort on filesystems without fsync.
                }
            }
            atomicReplace(tmp, file)
        } catch (_: Throwable) {
            try { tmp.delete() } catch (_: Throwable) { /* ignore */ }
            false
        }
    }

    /** Replaces `target` with sibling `tmp` using `renameTo` (atomic within a directory on Linux/Android, API 24+). */
    fun atomicReplace(tmp: File, target: File): Boolean {
        return try {
            if (tmp.renameTo(target)) return true
            if (target.isFile && target.delete() && tmp.renameTo(target)) return true
            tmp.delete()
            false
        } catch (_: Throwable) {
            try { tmp.delete() } catch (_: Throwable) { /* ignore */ }
            false
        }
    }

    /** Collects every valid `/kept/<name>` filename currently referenced by any kept record. */
    fun allowedAssetNames(records: Collection<KeptRecord>): Set<String> {
        val names = HashSet<String>()
        for (r in records) {
            names.addAll(r.allLocalAssetNames())
        }
        return names
    }

    /** Collects every asset name owned by a live record or an active unstopped worker (for safe cleanup filtering). */
    @JvmOverloads
    fun inUseAssetNames(
        records: Collection<KeptRecord>,
        activeWorkerAssets: Collection<String> = emptyList(),
    ): Set<String> {
        val names = HashSet<String>(allowedAssetNames(records))
        for (name in activeWorkerAssets) {
            if (KeepPlan.isValidKeptName(name)) names.add(name)
        }
        return names
    }

    /** Keeps only candidate asset names that do not belong to anything currently present or downloading. */
    fun filterDeletableAssets(
        candidates: Collection<String>,
        inUseNames: Set<String>,
    ): List<String> {
        if (candidates.isEmpty()) return emptyList()
        val out = ArrayList<String>(candidates.size)
        val seen = HashSet<String>(candidates.size)
        for (name in candidates) {
            if (name !in inUseNames && seen.add(name)) {
                out.add(name)
            }
        }
        return out
    }
}
