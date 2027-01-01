package org.couch.shell

import android.app.UiModeManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.SystemClock
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

interface KeepTransferHost {
    val requiresUnmetered: Boolean? get() = null
    fun updateNotification(summary: KeepTransferSummary)
    fun finishHost(reschedule: Boolean)
}

data class KeptPlayable(
    val key: String,
    val uri: String,
    val mimeType: String?,
    val fileBytes: Long,
    val words: FilmWords?,
)

/**
 * Process-wide coordinator for keeping films and episodes on the phone.
 *
 * - Lazy initialization: constructing the singleton performs zero disk or IPC I/O so startup stays fast.
 * - Runs up to 2 transfers concurrently inside a user-initiated JobService (API 34+) or `dataSync`
 *   foreground Service (API 24-33), surviving app close/swipe-away and resuming after reboot on open.
 * - Never logs URLs or puts URLs in notifications or error text.
 */
class KeepManager private constructor(context: Context) {

    private class ActiveWorker(
        val key: String,
        val file: String,
        @Volatile var liveGot: Long,
        @Volatile var cleanupUri: String? = null,
    ) {
        val stopFlag = AtomicBoolean(false)
        @Volatile var stopReason: KeepStopReason = KeepStopReason.NONE
        @Volatile var phase: WorkerPhase = WorkerPhase.ASSETS
        @Volatile var currentConn: HttpURLConnection? = null
        val cleanupAssets = CopyOnWriteArrayList<String>()
    }

    private val appCtx = context.applicationContext
    val storage = KeepStorage(appCtx)
    val networkMonitor = NetworkMonitor(appCtx)

    // Strict lock ordering: always `diskLock`/`scheduleLock`/`assetLock` before `lock`, never `lock` before them,
    // and never nest them with each other. Main thread only ever acquires `lock`.
    private val diskLock = Any()
    private val scheduleLock = Any()
    private val assetLock = Any()
    private val lock = Object()

    private val ioExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "couch-keep-io").apply { isDaemon = true }
    }

    private val records = LinkedHashMap<String, KeptRecord>()
    private val failureCounts = HashMap<String, Int>()
    private val nextRetryAtMs = HashMap<String, Long>()
    private val activeWorkers = HashMap<String, ActiveWorker>()
    private val throttle = KeepEventThrottle()

    private val listeners = CopyOnWriteArrayList<(String) -> Unit>()

    @Volatile
    private var loaded: Boolean = false

    @Volatile
    private var serverBaseUrl: String? = null

    @Volatile
    private var activityInForeground: Boolean = false

    @Volatile
    private var lastGalleryCheckMs: Long = 0L

    private var attachedHost: KeepTransferHost? = null
    private val runnerGate = TransferRunnerGate()
    private var lastNotifUpdateMs: Long = 0L
    private var scheduledJobRequiresUnmetered: Boolean? = null
    private var scheduleEpoch: Long = 0L

    private val networkListener: (NetworkSnapshot, NetworkSnapshot) -> Unit = { prev, next ->
        onNetworkChanged(prev, next)
    }

    fun isTvDevice(): Boolean {
        val uiMode = appCtx.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    fun setServerBaseUrl(url: String?) {
        val clean = url?.trim()?.trimEnd('/')?.takeIf { it.isNotEmpty() }
        if (clean != null) {
            serverBaseUrl = clean
        }
    }

    fun currentServerBaseUrl(): String? {
        serverBaseUrl?.let { return it }
        val saved = try {
            appCtx.getSharedPreferences(SHELL_PREFS_NAME, Context.MODE_PRIVATE)
                .getString(KEY_SERVER_URL, null)
                ?.trim()
                ?.trimEnd('/')
                ?.takeIf { it.isNotEmpty() }
        } catch (_: Exception) {
            null
        }
        val fallback = saved ?: ShellConfig.normalizeDefaultServer(BuildConfig.DEFAULT_SERVER)
        if (fallback != null) serverBaseUrl = fallback
        return fallback
    }

    fun setActivityForeground(foreground: Boolean) {
        activityInForeground = foreground
    }

    fun addKeptEventListener(listener: (String) -> Unit) {
        listeners.addIfAbsent(listener)
    }

    fun removeKeptEventListener(listener: (String) -> Unit) {
        listeners.remove(listener)
    }

    /** Called off the main thread once the page is rendered (and on returning to foreground). */
    fun onAppOpenedAsync(serverUrl: String?) {
        if (isTvDevice()) return
        setServerBaseUrl(serverUrl)
        ioExecutor.execute {
            ensureLoaded()
            networkMonitor.addListener(networkListener)
            networkMonitor.ensureRegistered()
            pruneMissingDoneFiles(force = true)
            reconcileAndSchedule(userInitiated = activityInForeground)
        }
    }

    /** Fast, zero-disk, zero-IPC check for whether a transfer holds back a quiet app update (main-thread safe). */
    fun blocksQuietUpdateFast(): Boolean {
        val snap = networkMonitor.lastKnownSnapshot()
        val online = snap?.online ?: false
        val unmetered = snap?.unmetered ?: false
        val (candidates, hasWorkers) = synchronized(lock) {
            if (!loaded && activeWorkers.isEmpty()) return false
            records.values.map { rec ->
                ScheduleCandidate(rec.key, rec.state, rec.allowMetered, rec.bytes, rec.got, 0L)
            } to activeWorkers.isNotEmpty()
        }
        return KeepPlan.hasTransferBlockingQuietUpdate(candidates, hasWorkers, online, unmetered)
    }

    /** Full disk + live network check for whether a transfer holds back a quiet app update (background thread only). */
    fun blocksQuietUpdate(): Boolean {
        if (isTvDevice()) return false
        ensureLoaded()
        val net = networkMonitor.snapshot()
        val (candidates, hasWorkers) = synchronized(lock) {
            records.values.map { rec ->
                ScheduleCandidate(rec.key, rec.state, rec.allowMetered, rec.bytes, rec.got, 0L)
            } to activeWorkers.isNotEmpty()
        }
        return KeepPlan.hasTransferBlockingQuietUpdate(candidates, hasWorkers, net.online, net.unmetered)
    }

    /** Fast, lock-free-friendly summary for synchronous `onStartJob`/`onStartCommand` notification setup. */
    fun currentSummaryFast(): KeepTransferSummary? {
        synchronized(lock) {
            return buildSummaryLocked()
        }
    }

    private fun ensureLoaded() {
        if (loaded) return
        synchronized(diskLock) {
            if (loaded) return
            val fromDisk = KeptStore.readFile(storage.keptJsonFile)
            val net = networkMonitor.snapshot()
            var changed = false
            synchronized(lock) {
                records.clear()
                for (rec in fromDisk) {
                    val normalized = if (rec.state == KeepState.COMING) {
                        changed = true
                        val nextState = if (net.online && KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)) {
                            KeepState.WIFI
                        } else {
                            KeepState.WAITING
                        }
                        rec.copy(state = nextState)
                    } else {
                        rec
                    }
                    records[normalized.key] = normalized
                }
                loaded = true
            }
            if (changed) {
                val snap = synchronized(lock) { ArrayList(records.values) }
                try {
                    KeptStore.writeFile(storage.keptJsonFile, snap)
                } catch (_: Throwable) { /* ignore */ }
            }
        }
    }

    private fun persistNow() {
        synchronized(diskLock) {
            val snap = synchronized(lock) { ArrayList(records.values) }
            try {
                KeptStore.writeFile(storage.keptJsonFile, snap)
            } catch (_: Throwable) {
                // Best effort; next piece or state transition writes again.
            }
        }
    }

    private fun persistAsync() {
        ioExecutor.execute { persistNow() }
    }

    // -------------------------------------------------------------------------
    // JS Bridge operations (always called from WebView's JavaBridge background thread)
    // -------------------------------------------------------------------------

    fun keep(specJson: String?, currentServer: String?): Boolean {
        if (isTvDevice()) return false
        setServerBaseUrl(currentServer)
        val server = currentServerBaseUrl()
        val req = KeptStore.parseKeepRequest(specJson, server) ?: return false

        ensureLoaded()
        networkMonitor.addListener(networkListener)
        networkMonitor.ensureRegistered()

        val net = networkMonitor.snapshot()
        val freeBytes = storage.availableBytes()
        val nowWall = System.currentTimeMillis()
        val nowMono = SystemClock.elapsedRealtime()

        var oldToDeleteUri: String? = null
        var oldToDeleteAssets: List<String> = emptyList()
        var workerToAbort: ActiveWorker? = null
        var updatedRecord: KeptRecord

        synchronized(lock) {
            val existing = records[req.key]
            if (existing != null && existing.file == req.file) {
                if (existing.state == KeepState.DONE) {
                    val presence = storage.videoPresence(existing.mediaUri, isDone = true)
                    if (!KeepPlan.shouldPruneVideo(presence)) {
                        updatedRecord = existing.copy(
                            info = if (req.info.isNotEmpty()) req.info else existing.info,
                            title = req.title.ifEmpty { existing.title },
                            line = req.line.ifEmpty { existing.line },
                            lengthMs = if (req.lengthMs > 0L) req.lengthMs else existing.lengthMs,
                            parts = req.parts ?: existing.parts,
                        )
                        records[req.key] = updatedRecord
                    } else {
                        oldToDeleteAssets = existing.allLocalAssetNames()
                        updatedRecord = newRecordFromRequest(req, nowWall, net, freeBytes)
                        records[req.key] = updatedRecord
                        failureCounts.remove(req.key)
                        nextRetryAtMs.remove(req.key)
                        throttle.forget(req.key)
                    }
                } else {
                    val hasPartial = existing.got > 0L || existing.mediaUri != null
                    val mergedBytes = if (hasPartial) {
                        if (existing.bytes > 0L) existing.bytes else req.bytes
                    } else {
                        req.bytes
                    }
                    val rem = if (mergedBytes > 0L) (mergedBytes - existing.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
                    val nextState = if (existing.state == KeepState.COMING) {
                        KeepState.COMING
                    } else {
                        KeepPlan.initialQueuedState(
                            isOnline = net.online,
                            isUnmetered = net.unmetered,
                            allowMetered = existing.allowMetered,
                            freeBytes = freeBytes,
                            remainingBytes = rem,
                        )
                    }
                    val nextSizeResets = if (existing.state == KeepState.FAILED && !hasPartial) 0 else existing.sizeResets
                    updatedRecord = existing.copy(
                        url = req.url,
                        bytes = mergedBytes,
                        state = nextState,
                        title = req.title.ifEmpty { existing.title },
                        line = req.line.ifEmpty { existing.line },
                        lengthMs = if (req.lengthMs > 0L) req.lengthMs else existing.lengthMs,
                        parts = req.parts ?: existing.parts,
                        info = if (req.info.isNotEmpty()) req.info else existing.info,
                        pictureUrl = existing.pictureUrl ?: req.pictureUrl,
                        wideUrl = existing.wideUrl ?: req.wideUrl,
                        wordsSpec = if (existing.assetsDone) emptyList() else existing.wordsSpec.ifEmpty { req.words },
                        sizeResets = nextSizeResets,
                    )
                    records[req.key] = updatedRecord
                    failureCounts.remove(req.key)
                    nextRetryAtMs.remove(req.key)
                }
            } else {
                if (existing != null) {
                    val w = activeWorkers[req.key]
                    if (w != null) {
                        if (w.cleanupUri == null) w.cleanupUri = existing.mediaUri
                        w.cleanupAssets.addAll(existing.allLocalAssetNames())
                        markWorkerStoppedLocked(w, KeepStopReason.REPLACED)
                        workerToAbort = w
                    } else {
                        oldToDeleteUri = existing.mediaUri
                        oldToDeleteAssets = existing.allLocalAssetNames()
                    }
                }
                updatedRecord = newRecordFromRequest(req, nowWall, net, freeBytes)
                records[req.key] = updatedRecord
                failureCounts.remove(req.key)
                nextRetryAtMs.remove(req.key)
                throttle.forget(req.key)
            }
            lock.notifyAll()
        }

        if (workerToAbort != null) {
            disconnectWorkerAsync(workerToAbort!!)
        }
        if (oldToDeleteUri != null || oldToDeleteAssets.isNotEmpty()) {
            val uri = oldToDeleteUri
            val assets = oldToDeleteAssets
            ioExecutor.execute {
                storage.deleteVideo(uri)
                deleteAssetsIfUnused(assets)
            }
        }

        persistNow()
        emitRecord(updatedRecord, nowMono = nowMono, force = true)
        reconcileAndSchedule(userInitiated = true)
        return true
    }

    private fun newRecordFromRequest(
        req: KeepRequest,
        nowWall: Long,
        net: NetworkSnapshot,
        freeBytes: Long,
    ): KeptRecord {
        val rem = if (req.bytes > 0L) req.bytes else KeepPlan.PIECE_BYTES
        val initial = KeepPlan.initialQueuedState(
            isOnline = net.online,
            isUnmetered = net.unmetered,
            allowMetered = false,
            freeBytes = freeBytes,
            remainingBytes = rem,
        )
        val hasAssets = req.pictureUrl != null || req.wideUrl != null || req.words.isNotEmpty()
        return KeptRecord(
            key = req.key,
            file = req.file,
            state = initial,
            url = req.url,
            bytes = req.bytes,
            got = 0L,
            addedMs = nowWall,
            allowMetered = false,
            title = req.title,
            line = req.line,
            lengthMs = req.lengthMs,
            parts = req.parts,
            info = req.info,
            mediaUri = null,
            displayName = null,
            mimeType = null,
            pictureUrl = req.pictureUrl,
            wideUrl = req.wideUrl,
            wordsSpec = req.words,
            assetsDone = !hasAssets,
            pictureFile = null,
            wideFile = null,
            wordsFiles = emptyList(),
        )
    }

    fun keepStop(rawKey: String?) {
        val key = rawKey?.trim().orEmpty()
        if (key.isEmpty()) return
        ensureLoaded()

        var removed: KeptRecord? = null
        var runningWorker: ActiveWorker? = null
        synchronized(lock) {
            removed = records.remove(key)
            failureCounts.remove(key)
            nextRetryAtMs.remove(key)
            throttle.forget(key)
            runningWorker = activeWorkers[key]
            val w = runningWorker
            val rec = removed
            if (w != null) {
                // The worker knows best: right at the end its file has another name than the list still says.
                if (w.cleanupUri == null) w.cleanupUri = rec?.mediaUri
                if (rec != null) w.cleanupAssets.addAll(rec.allLocalAssetNames())
                markWorkerStoppedLocked(w, KeepStopReason.USER_STOPPED)
            }
            lock.notifyAll()
        }

        if (runningWorker != null) {
            // Worker deletes mediaUri and local assets in its finally block once the FD is closed.
            disconnectWorkerAsync(runningWorker!!)
        } else if (removed != null) {
            val rec = removed!!
            ioExecutor.execute {
                storage.deleteVideo(rec.mediaUri)
                deleteAssetsIfUnused(rec.allLocalAssetNames())
            }
        }

        persistNow()
        updateHostAfterStateChange()
    }

    fun keepRemove(rawKey: String?) {
        // Same full cleanup for finished (or any) kept item.
        keepStop(rawKey)
    }

    fun keepNow(rawKey: String?) {
        val key = rawKey?.trim().orEmpty()
        if (key.isEmpty() || isTvDevice()) return
        ensureLoaded()
        networkMonitor.addListener(networkListener)
        networkMonitor.ensureRegistered()

        val freeBytes = storage.availableBytes()
        val nowMono = SystemClock.elapsedRealtime()
        var changed: KeptRecord? = null

        synchronized(lock) {
            val cur = records[key] ?: return
            if (cur.state == KeepState.DONE) return
            val rem = if (cur.bytes > 0L) (cur.bytes - cur.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
            val nextState = when (cur.state) {
                KeepState.WIFI, KeepState.WAITING -> {
                    if (KeepPlan.hasRoomFor(freeBytes, rem)) KeepState.WAITING else KeepState.FULL
                }
                KeepState.FULL -> {
                    if (KeepPlan.hasRoomFor(freeBytes, rem)) KeepState.WAITING else KeepState.FULL
                }
                else -> cur.state
            }
            val next = cur.copy(allowMetered = true, state = nextState)
            records[key] = next
            failureCounts.remove(key)
            nextRetryAtMs.remove(key)
            changed = next
            lock.notifyAll()
        }

        persistNow()
        changed?.let { emitRecord(it, nowMono = nowMono, force = true) }
        reconcileAndSchedule(userInitiated = true)
    }

    /** Stops and removes all actively downloading or queued items (called by the notification Stop button). */
    fun stopAllActive() {
        ensureLoaded()
        val toStop = ArrayList<String>()
        synchronized(lock) {
            for (rec in records.values) {
                if (rec.state == KeepState.COMING || rec.state == KeepState.WAITING) {
                    toStop.add(rec.key)
                }
            }
        }
        for (key in toStop) {
            keepStop(key)
            // The page did not ask for this, so it has to hear it.
            dispatchToListeners(KeptStore.removedEventJson(key))
        }
    }

    fun keptJson(): String {
        if (isTvDevice()) return "[]"
        ensureLoaded()
        pruneMissingDoneFiles(force = false)
        val snap: List<KeptRecord>
        val liveGots: Map<String, Long>
        synchronized(lock) {
            snap = ArrayList(records.values)
            liveGots = HashMap(activeWorkers.size)
            for ((k, w) in activeWorkers) {
                val rec = records[k]
                if (KeepPlan.canReportWorkerLiveGot(true, w.stopFlag.get(), w.file, rec?.file)) {
                    liveGots[k] = w.liveGot
                }
            }
        }
        return KeptStore.toWireListJson(snap, liveGots)
    }

    /** Resolves a `/kept/<name>` asset only if `<name>` is registered in the current kept list. */
    fun resolveKeptAsset(name: String): File? {
        if (isTvDevice() || !KeepPlan.isValidKeptName(name)) return null
        ensureLoaded()
        val allowed = synchronized(lock) {
            name in KeptStore.allowedAssetNames(records.values)
        }
        if (!allowed) return null
        val file = storage.assetFile(name) ?: return null
        return if (file.isFile) file else null
    }

    fun allowedAssetNames(): Set<String> {
        if (isTvDevice()) return emptySet()
        ensureLoaded()
        return synchronized(lock) { KeptStore.allowedAssetNames(records.values) }
    }

    /**
     * Resolves `key` for `load`/`warm`/`swap`.
     * Verifies the backing file still exists; if it was deleted in Gallery, prunes it and returns null.
     */
    fun resolvePlayable(rawKey: String?): KeptPlayable? {
        if (isTvDevice()) return null
        val key = rawKey?.trim().orEmpty()
        if (key.isEmpty()) return null
        ensureLoaded()
        val rec = synchronized(lock) { records[key] } ?: return null
        if (rec.state != KeepState.DONE || rec.mediaUri.isNullOrBlank()) return null

        when (storage.videoPresence(rec.mediaUri, isDone = true)) {
            // Storage that cannot be asked right now is no reason to call the film gone: the player finds out by itself.
            VideoPresence.PRESENT, VideoPresence.UNAVAILABLE -> Unit
            VideoPresence.MISSING -> {
                removeMissingRecord(rec.key)
                return null
            }
        }

        val words = if (rec.title.isNotEmpty()) {
            FilmWords(
                title = rec.title,
                line = rec.line,
                picture = rec.pictureFile?.let { "/kept/$it" }.orEmpty(),
            )
        } else {
            null
        }
        return KeptPlayable(
            key = rec.key,
            uri = rec.mediaUri,
            mimeType = rec.mimeType,
            fileBytes = rec.bytes,
            words = words,
        )
    }

    /** Checks whether a currently playing kept item is still on disk (for mid-playback deletion handling). */
    fun verifyStillPresentOrPrune(rawKey: String?): Boolean {
        val key = rawKey?.trim().orEmpty()
        if (key.isEmpty()) return true
        ensureLoaded()
        val rec = synchronized(lock) { records[key] } ?: return false
        return when (storage.videoPresence(rec.mediaUri, isDone = rec.state == KeepState.DONE)) {
            VideoPresence.PRESENT, VideoPresence.UNAVAILABLE -> true
            VideoPresence.MISSING -> {
                removeMissingRecord(key)
                false
            }
        }
    }

    private fun removeMissingRecord(key: String) {
        var removed: KeptRecord? = null
        synchronized(lock) {
            val cur = records[key]
            if (cur != null && cur.state == KeepState.DONE) {
                removed = records.remove(key)
                throttle.forget(key)
            }
        }
        val rec = removed ?: return
        dispatchToListeners(KeptStore.removedEventJson(rec.key))
        ioExecutor.execute {
            deleteAssetsIfUnused(rec.allLocalAssetNames())
            persistNow()
        }
    }

    private fun pruneMissingDoneFiles(force: Boolean) {
        if (!storage.isExternalStorageMounted()) return
        val now = SystemClock.elapsedRealtime()
        if (!force && now - lastGalleryCheckMs < GALLERY_CHECK_MIN_INTERVAL_MS) return
        lastGalleryCheckMs = now

        val doneSnapshot = synchronized(lock) {
            records.values.filter { it.state == KeepState.DONE }
        }
        if (doneSnapshot.isEmpty()) return

        val missingByKey = HashMap<String, String?>()
        for (rec in doneSnapshot) {
            if (KeepPlan.shouldPruneVideo(storage.videoPresence(rec.mediaUri, isDone = true))) {
                missingByKey[rec.key] = rec.mediaUri
            }
        }
        if (missingByKey.isEmpty()) return

        val removedKeys = ArrayList<String>(missingByKey.size)
        val assetsToDelete = ArrayList<String>()
        synchronized(lock) {
            for ((key, checkedUri) in missingByKey) {
                val cur = records[key]
                if (cur != null && cur.state == KeepState.DONE && cur.mediaUri == checkedUri) {
                    records.remove(key)
                    throttle.forget(key)
                    removedKeys.add(key)
                    assetsToDelete.addAll(cur.allLocalAssetNames())
                }
            }
        }
        if (removedKeys.isEmpty()) return
        if (assetsToDelete.isNotEmpty()) {
            deleteAssetsIfUnused(assetsToDelete)
        }
        persistAsync()
        for (key in removedKeys) {
            dispatchToListeners(KeptStore.removedEventJson(key))
        }
    }

    // -------------------------------------------------------------------------
    // Transfer host attachment & scheduling (API 34+ UDT Job / API 24-33 FGS)
    // -------------------------------------------------------------------------

    fun attachTransferHost(host: KeepTransferHost) {
        synchronized(lock) {
            attachedHost = host
            val runnerId = runnerGate.onHostAttached()
            if (runnerId != null) {
                Thread({ runTransferLoop(runnerId) }, "couch-keep-runner").start()
            }
            lock.notifyAll()
        }
    }

    fun wakeTransferRunner() {
        synchronized(lock) {
            lock.notifyAll()
        }
    }

    /**
     * Called when Android stops the JobService (`onStopJob`) or destroys the foreground Service.
     * Cleanly aborts in-flight pieces without advancing `got` or counting retry failures.
     * Returns true if the system should reschedule the Job with its current constraints.
     */
    fun detachTransferHost(host: KeepTransferHost, systemStopped: Boolean): Boolean {
        val workersToStop: List<ActiveWorker>
        val hasPendingWork: Boolean
        synchronized(lock) {
            if (attachedHost === host) {
                attachedHost = null
                runnerGate.onHostDetached()
            }
            workersToStop = if (systemStopped) ArrayList(activeWorkers.values) else emptyList()
            for (w in workersToStop) {
                markWorkerStoppedLocked(w, KeepStopReason.HOST_STOPPED)
            }
            hasPendingWork = records.values.any {
                it.state == KeepState.COMING || it.state == KeepState.WAITING || it.state == KeepState.WIFI
            }
            lock.notifyAll()
        }
        for (w in workersToStop) {
            disconnectWorkerAsync(w)
        }
        return systemStopped && hasPendingWork
    }

    private fun onNetworkChanged(prev: NetworkSnapshot, next: NetworkSnapshot) {
        if (isTvDevice()) return
        ioExecutor.execute {
            ensureLoaded()
            val workersToDisconnect = ArrayList<ActiveWorker>()
            val changedToEmit = ArrayList<KeptRecord>()
            val nowMono = SystemClock.elapsedRealtime()
            var stateMutated = false

            synchronized(lock) {
                for (key in ArrayList(records.keys)) {
                    val rec = records[key] ?: continue
                    when (rec.state) {
                        KeepState.WIFI -> {
                            if (next.online && !KeepPlan.shouldWaitForWifi(next.unmetered, rec.allowMetered)) {
                                val updated = rec.copy(state = KeepState.WAITING)
                                records[key] = updated
                                nextRetryAtMs.remove(key)
                                changedToEmit.add(updated)
                                stateMutated = true
                            }
                        }
                        KeepState.WAITING -> {
                            if (next.online && KeepPlan.shouldWaitForWifi(next.unmetered, rec.allowMetered)) {
                                val updated = rec.copy(state = KeepState.WIFI)
                                records[key] = updated
                                nextRetryAtMs.remove(key)
                                changedToEmit.add(updated)
                                stateMutated = true
                            } else if ((!prev.online && next.online) || (!prev.unmetered && next.unmetered)) {
                                // Connection or Wi-Fi just came back: try right away without waiting out backoff.
                                nextRetryAtMs.remove(key)
                            }
                        }
                        KeepState.COMING -> {
                            val w = activeWorkers[key]
                            if (w != null && w.file == rec.file) {
                                if (!next.online) {
                                    markWorkerStoppedLocked(w, KeepStopReason.OFFLINE)
                                    workersToDisconnect.add(w)
                                } else if (KeepPlan.shouldWaitForWifi(next.unmetered, rec.allowMetered)) {
                                    markWorkerStoppedLocked(w, KeepStopReason.METERED)
                                    workersToDisconnect.add(w)
                                }
                            }
                        }
                        else -> Unit
                    }
                }
                lock.notifyAll()
            }

            for (w in workersToDisconnect) {
                disconnectWorkerAsync(w)
            }
            if (stateMutated) {
                persistAsync()
            }
            for (rec in changedToEmit) {
                emitRecord(rec, nowMono = nowMono, force = true)
            }
            reconcileAndSchedule(userInitiated = activityInForeground)
        }
    }

    private fun reconcileAndSchedule(userInitiated: Boolean) {
        if (isTvDevice()) return
        ensureLoaded()
        val net = networkMonitor.snapshot()
        val nowMono = SystemClock.elapsedRealtime()
        val changedToEmit = ArrayList<KeptRecord>()
        var mutated = false

        synchronized(lock) {
            for (key in ArrayList(records.keys)) {
                val rec = records[key] ?: continue
                if (rec.state == KeepState.WIFI &&
                    net.online &&
                    !KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)
                ) {
                    val updated = rec.copy(state = KeepState.WAITING)
                    records[key] = updated
                    nextRetryAtMs.remove(key)
                    changedToEmit.add(updated)
                    mutated = true
                } else if (rec.state == KeepState.WAITING &&
                    net.online &&
                    KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)
                ) {
                    val updated = rec.copy(state = KeepState.WIFI)
                    records[key] = updated
                    nextRetryAtMs.remove(key)
                    changedToEmit.add(updated)
                    mutated = true
                }
            }
            if (attachedHost != null) lock.notifyAll()
        }

        if (mutated) {
            persistAsync()
            for (rec in changedToEmit) {
                emitRecord(rec, nowMono = nowMono, force = true)
            }
        }

        synchronized(scheduleLock) {
            var hasRunnableNow = false
            var hasAnyQueued = false
            var anyAllowMetered = false
            var estBytes = 0L
            var hostAlreadyRunning = false
            var runningReqUnmetered: Boolean? = null

            synchronized(lock) {
                for (rec in records.values) {
                    if (rec.state == KeepState.COMING || rec.state == KeepState.WAITING || rec.state == KeepState.WIFI) {
                        hasAnyQueued = true
                        if (rec.allowMetered) anyAllowMetered = true
                        val rem = if (rec.bytes > 0L) (rec.bytes - rec.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
                        estBytes += rem
                        if (net.online && (rec.state == KeepState.COMING ||
                                (rec.state == KeepState.WAITING && !KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)))
                        ) {
                            hasRunnableNow = true
                        }
                    }
                }
                val host = attachedHost
                hostAlreadyRunning = host != null
                runningReqUnmetered = host?.requiresUnmetered ?: scheduledJobRequiresUnmetered
                if (hostAlreadyRunning) lock.notifyAll()
            }

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val requireUnmetered = !anyAllowMetered
                val pendingJob = KeepTransferJobService.pendingJobState(appCtx)
                when (
                    val action = KeepPlan.planTransferJob(
                        hasAnyQueued = hasAnyQueued,
                        requireUnmetered = requireUnmetered,
                        hostRunning = hostAlreadyRunning,
                        runningJobRequiresUnmetered = runningReqUnmetered,
                        pendingJob = pendingJob,
                        userInitiated = userInitiated,
                    )
                ) {
                    TransferJobAction.KeepAsIs -> Unit
                    TransferJobAction.Cancel -> {
                        KeepTransferJobService.cancel(appCtx)
                        synchronized(lock) {
                            if (attachedHost == null) {
                                scheduledJobRequiresUnmetered = null
                            }
                            scheduleEpoch++
                        }
                    }
                    is TransferJobAction.Schedule -> {
                        scheduleCounted(action.requireUnmetered) {
                            KeepTransferJobService.schedule(
                                context = appCtx,
                                requireUnmetered = action.requireUnmetered,
                                estimatedDownloadBytes = estBytes,
                                userInitiated = action.userInitiated,
                            )
                        }
                    }
                }
            } else {
                if (hasRunnableNow && !hostAlreadyRunning) {
                    KeepTransferService.start(appCtx)
                }
            }
        }
    }

    /**
     * Counts a new job BEFORE Android gets it, because Android may start it before `schedule` comes back.
     * A job that was counted afterwards took itself for an old one, and let go of the download at its end.
     * Only while holding `scheduleLock`.
     */
    private fun scheduleCounted(requireUnmetered: Boolean, schedule: () -> Boolean) {
        val before = synchronized(lock) {
            val held = scheduledJobRequiresUnmetered
            scheduledJobRequiresUnmetered = requireUnmetered
            scheduleEpoch++
            held
        }
        if (schedule()) return
        synchronized(lock) {
            scheduledJobRequiresUnmetered = before
            scheduleEpoch--
        }
    }

    private fun updateHostAfterStateChange() {
        synchronized(lock) {
            lock.notifyAll()
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            synchronized(scheduleLock) {
                val shouldCancel = synchronized(lock) {
                    val hasAnyQueued = records.values.any {
                        it.state == KeepState.COMING || it.state == KeepState.WAITING || it.state == KeepState.WIFI
                    }
                    !hasAnyQueued && attachedHost == null
                }
                if (shouldCancel) {
                    KeepTransferJobService.cancel(appCtx)
                    synchronized(lock) {
                        if (attachedHost == null) {
                            scheduledJobRequiresUnmetered = null
                        }
                        scheduleEpoch++
                    }
                }
            }
        }
    }

    private fun runTransferLoop(runnerId: Long) {
        ensureLoaded()
        networkMonitor.addListener(networkListener)
        networkMonitor.ensureRegistered()

        var lastSeenHost: KeepTransferHost? = null
        var myHostEpoch = 0L

        try {
            while (true) {
                val net = networkMonitor.snapshot()
                val freeBytes = storage.availableBytes()
                val nowMono = SystemClock.elapsedRealtime()
                val toStart = ArrayList<Pair<KeptRecord, ActiveWorker>>()
                val stateTransitions = ArrayList<KeptRecord>()
                var summaryToShow: KeepTransferSummary? = null
                var hostSnapshot: KeepTransferHost? = null
                var waitMs = 0L
                var maybeExit = false

                synchronized(lock) {
                    val host = attachedHost ?: return
                    if (host !== lastSeenHost) {
                        lastSeenHost = host
                        myHostEpoch = scheduleEpoch
                    }
                    hostSnapshot = host

                    // Reconcile WAITING <-> WIFI on live network before scheduling.
                    for (key in ArrayList(records.keys)) {
                        val rec = records[key] ?: continue
                        if (rec.state == KeepState.WIFI &&
                            net.online &&
                            !KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)
                        ) {
                            val next = rec.copy(state = KeepState.WAITING)
                            records[key] = next
                            nextRetryAtMs.remove(key)
                            stateTransitions.add(next)
                        } else if (rec.state == KeepState.WAITING &&
                            net.online &&
                            KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)
                        ) {
                            val next = rec.copy(state = KeepState.WIFI)
                            records[key] = next
                            nextRetryAtMs.remove(key)
                            stateTransitions.add(next)
                        }
                    }

                    // Mark waiting items that can no longer fit in free space as FULL.
                    if (net.online) {
                        val activeReserved = records.values
                            .filter { it.state == KeepState.COMING }
                            .sumOf { if (it.bytes > 0L) (it.bytes - it.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES }
                        for (key in ArrayList(records.keys)) {
                            val rec = records[key] ?: continue
                            if (rec.state != KeepState.WAITING) continue
                            if (KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)) continue
                            if ((nextRetryAtMs[key] ?: 0L) > nowMono) continue
                            val rem = if (rec.bytes > 0L) (rec.bytes - rec.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
                            if (!KeepPlan.hasRoomFor(freeBytes, rem, activeReserved)) {
                                // Only mark FULL if it cannot fit even on its own (or no other active download is reserving).
                                if (!KeepPlan.hasRoomFor(freeBytes, rem, 0L)) {
                                    val fullRec = rec.copy(state = KeepState.FULL)
                                    records[key] = fullRec
                                    stateTransitions.add(fullRec)
                                }
                            }
                        }
                    }

                    val candidates = records.values.map { rec ->
                        ScheduleCandidate(
                            key = rec.key,
                            state = rec.state,
                            allowMetered = rec.allowMetered,
                            bytes = rec.bytes,
                            got = rec.got,
                            nextRetryAtMs = nextRetryAtMs[rec.key] ?: 0L,
                        )
                    }

                    val chosenKeys = KeepPlan.selectToStart(
                        items = candidates,
                        nowMs = nowMono,
                        isOnline = net.online,
                        isUnmetered = net.unmetered,
                        freeBytes = freeBytes,
                    )

                    for (key in chosenKeys) {
                        if (key in activeWorkers) continue
                        val rec = records[key] ?: continue
                        if (!KeepPlan.canTransition(rec.state, KeepState.COMING)) continue
                        val started = rec.copy(state = KeepState.COMING)
                        records[key] = started
                        val worker = ActiveWorker(
                            key = key,
                            file = started.file,
                            liveGot = started.got,
                            cleanupUri = started.mediaUri,
                        )
                        worker.cleanupAssets.addAll(started.allLocalAssetNames())
                        activeWorkers[key] = worker
                        toStart.add(started to worker)
                    }

                    summaryToShow = buildSummaryLocked()

                    if (toStart.isEmpty() && stateTransitions.isEmpty()) {
                        val hasRunning = activeWorkers.isNotEmpty()
                        val nextWake = KeepPlan.nextRetryWakeupMs(candidates, net.online, net.unmetered)
                        val hasReadyNow = net.online && candidates.any {
                            it.state == KeepState.WAITING &&
                                !KeepPlan.shouldWaitForWifi(net.unmetered, it.allowMetered) &&
                                it.nextRetryAtMs <= nowMono &&
                                KeepPlan.hasRoomFor(
                                    freeBytes,
                                    if (it.bytes > 0L) (it.bytes - it.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES,
                                )
                        }
                        if (!hasRunning && nextWake == null && !hasReadyNow) {
                            maybeExit = true
                        } else {
                            waitMs = when {
                                hasRunning && nextWake != null -> (nextWake - nowMono).coerceIn(50L, 1_000L)
                                hasRunning -> 1_000L
                                nextWake != null -> (nextWake - nowMono).coerceIn(50L, 30_000L)
                                else -> 500L
                            }
                        }
                    }
                }

                if (maybeExit && hostSnapshot != null) {
                    val exitingHost = hostSnapshot!!
                    var shouldBreak = false
                    synchronized(scheduleLock) {
                        val exitNet = networkMonitor.snapshot()
                        val exitFree = storage.availableBytes()
                        val exitNow = SystemClock.elapsedRealtime()
                        var exitAction: LoopExitJobAction? = null
                        var estBytes = 0L

                        synchronized(lock) {
                            if (attachedHost !== exitingHost) {
                                shouldBreak = true
                            } else {
                                val cands = records.values.map { rec ->
                                    ScheduleCandidate(
                                        key = rec.key,
                                        state = rec.state,
                                        allowMetered = rec.allowMetered,
                                        bytes = rec.bytes,
                                        got = rec.got,
                                        nextRetryAtMs = nextRetryAtMs[rec.key] ?: 0L,
                                    )
                                }
                                val hasRunning = activeWorkers.isNotEmpty()
                                val nextWake = KeepPlan.nextRetryWakeupMs(cands, exitNet.online, exitNet.unmetered)
                                val hasReadyNow = exitNet.online && cands.any {
                                    (it.state == KeepState.WAITING || it.state == KeepState.WIFI) &&
                                        !KeepPlan.shouldWaitForWifi(exitNet.unmetered, it.allowMetered) &&
                                        it.nextRetryAtMs <= exitNow &&
                                        KeepPlan.hasRoomFor(
                                            exitFree,
                                            if (it.bytes > 0L) (it.bytes - it.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES,
                                        )
                                }
                                if (!hasRunning && nextWake == null && !hasReadyNow) {
                                    var hasRemainingWork = false
                                    var anyAllowMetered = false
                                    for (r in records.values) {
                                        if (r.state == KeepState.COMING || r.state == KeepState.WAITING || r.state == KeepState.WIFI) {
                                            hasRemainingWork = true
                                            if (r.allowMetered) anyAllowMetered = true
                                            estBytes += if (r.bytes > 0L) (r.bytes - r.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
                                        }
                                    }
                                    val newerActive = scheduleEpoch != myHostEpoch
                                    val hostReq = exitingHost.requiresUnmetered ?: scheduledJobRequiresUnmetered
                                    attachedHost = null
                                    runnerGate.onRunnerExitLoop(runnerId)
                                    shouldBreak = true
                                    exitAction = KeepPlan.planLoopExitJob(
                                        hasRemainingWork = hasRemainingWork,
                                        requireUnmetered = !anyAllowMetered,
                                        finishedHostRequiresUnmetered = hostReq,
                                        newerHostOrScheduleActive = newerActive,
                                        userInitiated = activityInForeground,
                                    )
                                }
                            }
                        }

                        val action = exitAction
                        if (action != null) {
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                                when (action) {
                                    is LoopExitJobAction.FinishHost -> {
                                        exitingHost.finishHost(reschedule = action.reschedule)
                                        if (!action.reschedule) {
                                            synchronized(lock) {
                                                if (attachedHost == null && scheduleEpoch == myHostEpoch) {
                                                    scheduledJobRequiresUnmetered = null
                                                }
                                            }
                                        }
                                    }
                                    is LoopExitJobAction.FinishAndSchedule -> {
                                        exitingHost.finishHost(reschedule = false)
                                        val stillClear = synchronized(lock) {
                                            attachedHost == null && scheduleEpoch == myHostEpoch
                                        }
                                        if (stillClear) {
                                            scheduleCounted(action.requireUnmetered) {
                                                KeepTransferJobService.schedule(
                                                    context = appCtx,
                                                    requireUnmetered = action.requireUnmetered,
                                                    estimatedDownloadBytes = estBytes,
                                                    userInitiated = action.userInitiated,
                                                )
                                            }
                                        }
                                    }
                                }
                            } else {
                                exitingHost.finishHost(reschedule = false)
                            }
                        }
                    }
                    if (shouldBreak) break
                    continue
                }

                if (stateTransitions.isNotEmpty()) {
                    persistAsync()
                    for (rec in stateTransitions) {
                        emitRecord(rec, nowMono = nowMono, force = true)
                    }
                }

                if (toStart.isNotEmpty()) {
                    persistAsync()
                    for ((rec, worker) in toStart) {
                        emitRecord(rec, nowMono = nowMono, force = true)
                        Thread({ runWorker(worker) }, "couch-keep-w").start()
                    }
                }

                if (summaryToShow != null && hostSnapshot != null) {
                    maybePushNotification(hostSnapshot!!, summaryToShow!!, force = toStart.isNotEmpty())
                }

                if (waitMs > 0L) {
                    synchronized(lock) {
                        if (attachedHost != null) {
                            try {
                                lock.wait(waitMs)
                            } catch (_: InterruptedException) { /* wake */ }
                        }
                    }
                }
            }
        } finally {
            synchronized(lock) {
                val nextRunnerId = runnerGate.onRunnerFinally(runnerId)
                if (nextRunnerId != null) {
                    Thread({ runTransferLoop(nextRunnerId) }, "couch-keep-runner").start()
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Individual download worker (assets first, then 32 MiB sequential pieces)
    // -------------------------------------------------------------------------

    private fun runWorker(worker: ActiveWorker) {
        val key = worker.key
        var handle: KeepStorage.VideoWriteHandle? = null

        try {
            // Phase 1: Fetch picture, wide, and subtitle words first (3 attempts each; missing never stops the film).
            worker.phase = WorkerPhase.ASSETS
            val initial = synchronized(lock) {
                val cur = records[key]
                if (activeWorkers[key] === worker && cur != null && cur.file == worker.file) cur else null
            } ?: return
            if (worker.stopFlag.get()) {
                handleWorkerStop(worker, WorkerPhase.ASSETS, null)
                return
            }
            if (!initial.assetsDone) {
                fetchAssetsForRecord(worker, initial)
            }
            if (worker.stopFlag.get()) {
                handleWorkerStop(worker, WorkerPhase.ASSETS, null)
                return
            }

            // Phase 2: Fetch video sequentially in 32 MiB Range pieces into one open "rw" handle.
            worker.phase = WorkerPhase.PIECE
            while (!worker.stopFlag.get()) {
                val rec = synchronized(lock) {
                    val cur = records[key]
                    if (activeWorkers[key] === worker && cur != null && cur.file == worker.file) cur else null
                } ?: break
                val net = networkMonitor.snapshot()
                if (!net.online) {
                    synchronized(lock) { markWorkerStoppedLocked(worker, KeepStopReason.OFFLINE) }
                    break
                }
                if (KeepPlan.shouldWaitForWifi(net.unmetered, rec.allowMetered)) {
                    synchronized(lock) { markWorkerStoppedLocked(worker, KeepStopReason.METERED) }
                    break
                }

                val knownTotal = KeepPlan.effectiveKnownTotalBytes(rec.bytes, rec.got, rec.mediaUri != null)
                val piece = KeepPlan.nextPiece(rec.got, knownTotal)
                if (piece == null) {
                    // All bytes are flushed on disk: verify length, clear IS_PENDING, mark done.
                    finalizeWorkerItem(worker, rec, handle)
                    handle = null
                    return
                }

                val remaining = if (rec.bytes > 0L) (rec.bytes - rec.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
                if (!KeepPlan.hasRoomFor(storage.availableBytes(), remaining)) {
                    transitionFromWorker(worker, KeepState.FULL, clearRetry = true)
                    return
                }

                // If resuming an already-created pending file, open the single "rw" handle once.
                if (rec.mediaUri != null && handle == null) {
                    val opened = storage.openVideoForWrite(rec.mediaUri)
                    if (opened == null) {
                        // Backing pending file vanished before finishing: restart from byte 0.
                        val owned = synchronized(lock) {
                            val cur = records[key]
                            if (!isWorkerOwnerLocked(worker, cur)) {
                                false
                            } else {
                                records[key] = cur!!.copy(mediaUri = null, got = 0L)
                                worker.liveGot = 0L
                                true
                            }
                        }
                        if (!owned) break
                        persistNow()
                        continue
                    }
                    handle = opened
                    val diskSize = try { opened.size() } catch (_: Exception) { 0L }
                    if (diskSize < rec.got) {
                        val rewound = (diskSize / KeepPlan.PIECE_BYTES) * KeepPlan.PIECE_BYTES
                        val owned = synchronized(lock) {
                            val cur = records[key]
                            if (!isWorkerOwnerLocked(worker, cur)) {
                                false
                            } else {
                                records[key] = cur!!.copy(got = rewound)
                                worker.liveGot = rewound
                                true
                            }
                        }
                        if (!owned) break
                        persistNow()
                        continue
                    }
                }

                val outcome = downloadSinglePiece(worker, rec, piece, handle)
                handle = outcome.handle
                when (outcome.result) {
                    PieceStepResult.OK -> {
                        // Next loop iteration fetches the next 32 MiB piece (or finalizes when whole).
                    }
                    PieceStepResult.ABORTED -> break
                    PieceStepResult.SIZE_MISMATCH -> {
                        try { handle?.close() } catch (_: Exception) { /* ignore */ }
                        handle = null
                        val oldUri = rec.mediaUri ?: worker.cleanupUri
                        worker.cleanupUri = null
                        storage.deleteVideo(oldUri)
                        val nowMono = SystemClock.elapsedRealtime()
                        var restart = false
                        val updated = synchronized(lock) {
                            val cur = records[key]
                            if (!isWorkerOwnerLocked(worker, cur)) {
                                null
                            } else if (KeepPlan.decideSizeMismatch(cur!!.sizeResets) == SizeMismatchAction.RESTART_FROM_ZERO) {
                                restart = true
                                val next = cur.copy(
                                    got = 0L,
                                    bytes = 0L,
                                    mediaUri = null,
                                    displayName = null,
                                    mimeType = null,
                                    sizeResets = cur.sizeResets + 1,
                                )
                                records[key] = next
                                failureCounts.remove(key)
                                nextRetryAtMs.remove(key)
                                worker.liveGot = 0L
                                next
                            } else {
                                val next = cur.copy(
                                    state = KeepState.FAILED,
                                    got = 0L,
                                    mediaUri = null,
                                    displayName = null,
                                    mimeType = null,
                                )
                                records[key] = next
                                failureCounts.remove(key)
                                nextRetryAtMs.remove(key)
                                worker.liveGot = 0L
                                next
                            }
                        }
                        if (updated == null) break
                        persistNow()
                        emitRecord(updated, nowMono = nowMono, force = true)
                        if (restart) continue
                        return
                    }
                    PieceStepResult.ADDRESS_EXPIRED -> {
                        transitionFromWorker(worker, KeepState.ADDRESS, clearRetry = true)
                        return
                    }
                    PieceStepResult.FULL -> {
                        transitionFromWorker(worker, KeepState.FULL, clearRetry = true)
                        return
                    }
                    PieceStepResult.FAILED -> {
                        transitionFromWorker(worker, KeepState.FAILED, clearRetry = true)
                        return
                    }
                    PieceStepResult.RETRY -> {
                        scheduleRetryFromWorker(worker)
                        return
                    }
                }
            }

            if (worker.stopFlag.get()) {
                handleWorkerStop(worker, worker.phase, handle)
                handle = null
            }
        } catch (_: Throwable) {
            if (worker.stopFlag.get()) {
                handleWorkerStop(worker, worker.phase, handle)
                handle = null
            } else {
                scheduleRetryFromWorker(worker)
            }
        } finally {
            try { handle?.close() } catch (_: Exception) { /* ignore */ }
            val conn = worker.currentConn
            worker.currentConn = null
            if (conn != null) {
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
            }
            val terminalCleanup = synchronized(lock) {
                worker.stopReason == KeepStopReason.USER_STOPPED ||
                    worker.stopReason == KeepStopReason.REPLACED
            }
            if (terminalCleanup) {
                storage.deleteVideo(worker.cleanupUri)
                deleteAssetsIfUnused(worker.cleanupAssets, excludingWorker = worker)
            } else {
                val stillComing = synchronized(lock) {
                    val cur = records[key]
                    activeWorkers[key] === worker && cur != null && cur.file == worker.file && cur.state == KeepState.COMING
                }
                if (stillComing) {
                    handleWorkerStop(worker, worker.phase, null)
                }
            }
            synchronized(lock) {
                if (activeWorkers[key] === worker) {
                    activeWorkers.remove(key)
                }
                lock.notifyAll()
            }
        }
    }

    private fun handleWorkerStop(
        worker: ActiveWorker,
        phase: WorkerPhase,
        handle: KeepStorage.VideoWriteHandle?,
    ) {
        try { handle?.close() } catch (_: Exception) { /* ignore */ }
        val key = worker.key
        val nowMono = SystemClock.elapsedRealtime()
        val net = networkMonitor.snapshot()
        val updated = synchronized(lock) {
            val cur = records[key]
            if (activeWorkers[key] !== worker || cur == null || cur.file != worker.file || cur.state != KeepState.COMING) {
                null
            } else {
                when (
                    val outcome = KeepPlan.resolveWorkerStop(
                        phase = phase,
                        reason = worker.stopReason,
                        isOnline = net.online,
                        isUnmetered = net.unmetered,
                        allowMetered = cur.allowMetered,
                    )
                ) {
                    WorkerStopOutcome.CleanupOwnFiles -> null
                    is WorkerStopOutcome.TransitionTo -> {
                        val next = cur.copy(state = outcome.state)
                        records[key] = next
                        worker.liveGot = next.got
                        next
                    }
                }
            }
        }
        if (updated != null) {
            persistNow()
            emitRecord(updated, nowMono = nowMono, force = true)
        }
    }

    private fun finalizeWorkerItem(
        worker: ActiveWorker,
        rec: KeptRecord,
        handle: KeepStorage.VideoWriteHandle?,
    ) {
        worker.phase = WorkerPhase.FINALIZING_BEFORE_COMMIT
        val key = rec.key
        val total = rec.bytes
        val uri = rec.mediaUri
        if (total <= 0L || uri.isNullOrBlank()) {
            try { handle?.close() } catch (_: Exception) { /* ignore */ }
            transitionFromWorker(worker, KeepState.FAILED, clearRetry = true)
            return
        }

        val lengthOk = try {
            if (handle != null) {
                val sz = handle.size()
                if (sz > total) handle.truncate(total)
                val finalSz = handle.size()
                if (finalSz == total) {
                    handle.flushPiece(includeMeta = true)
                }
                handle.close()
                finalSz == total
            } else {
                true
            }
        } catch (_: Exception) {
            try { handle?.close() } catch (_: Exception) { /* ignore */ }
            false
        }

        if (worker.stopFlag.get()) {
            handleWorkerStop(worker, WorkerPhase.FINALIZING_BEFORE_COMMIT, null)
            return
        }

        if (!lengthOk) {
            transitionFromWorker(worker, KeepState.FAILED, clearRetry = true)
            return
        }

        val finalUri = storage.finalizeVideo(uri, total)
        if (finalUri == null) {
            if (worker.stopFlag.get()) {
                handleWorkerStop(worker, WorkerPhase.FINALIZING_BEFORE_COMMIT, null)
            } else {
                transitionFromWorker(worker, KeepState.FAILED, clearRetry = true)
            }
            return
        }

        val doneRec = synchronized(lock) {
            // Before anything else, so the renamed file (Android 7 to 9) goes too when somebody stopped it just now.
            worker.cleanupUri = finalUri
            worker.phase = WorkerPhase.FINALIZED
            val cur = records[key]
            if (activeWorkers[key] !== worker || cur == null || cur.file != worker.file) return
            val outcome = KeepPlan.resolveWorkerStop(
                phase = WorkerPhase.FINALIZED,
                reason = worker.stopReason,
                isOnline = true,
                isUnmetered = true,
                allowMetered = cur.allowMetered,
            )
            if (outcome !is WorkerStopOutcome.TransitionTo) return
            val next = cur.copy(
                state = outcome.state,
                got = total,
                bytes = total,
                mediaUri = finalUri,
                wordsSpec = emptyList(),
            )
            records[key] = next
            failureCounts.remove(key)
            nextRetryAtMs.remove(key)
            worker.liveGot = total
            next
        }
        persistNow()
        emitRecord(doneRec, nowMono = SystemClock.elapsedRealtime(), force = true)
    }

    private enum class PieceStepResult {
        OK,
        ABORTED,
        SIZE_MISMATCH,
        ADDRESS_EXPIRED,
        FULL,
        FAILED,
        RETRY,
    }

    private data class PieceStepOutcome(
        val result: PieceStepResult,
        val handle: KeepStorage.VideoWriteHandle?,
    )

    private fun downloadSinglePiece(
        worker: ActiveWorker,
        rec: KeptRecord,
        piece: PieceRange,
        existingHandle: KeepStorage.VideoWriteHandle?,
    ): PieceStepOutcome {
        val server = currentServerBaseUrl()
        val opened = openRedirectedConnection(
            worker = worker,
            initialUrl = rec.url,
            serverBaseUrl = server,
            rangeHeader = "bytes=${piece.start}-${piece.end}",
            extraHeaders = emptyMap(),
        )
        if (opened == null) {
            return PieceStepOutcome(
                if (worker.stopFlag.get()) PieceStepResult.ABORTED else PieceStepResult.RETRY,
                existingHandle,
            )
        }
        if (opened.blockedRedirect) {
            return PieceStepOutcome(PieceStepResult.ADDRESS_EXPIRED, existingHandle)
        }

        val conn = opened.conn ?: return PieceStepOutcome(PieceStepResult.RETRY, existingHandle)
        var handle = existingHandle
        try {
            val code = conn.responseCode
            val contentRange = conn.getHeaderField("Content-Range")
            val contentLength = conn.getHeaderField("Content-Length")?.trim()?.toLongOrNull()
            val hasPartialFile = rec.mediaUri != null
            val knownTotal = KeepPlan.effectiveKnownTotalBytes(rec.bytes, rec.got, hasPartialFile)
            val verdict = KeepPlan.checkPieceHeader(
                statusCode = code,
                contentRangeHeader = contentRange,
                contentLengthHeader = contentLength,
                requested = piece,
                knownTotalBytes = knownTotal,
            )
            val accepted = when (verdict) {
                is PieceHeaderVerdict.Accept -> verdict
                PieceHeaderVerdict.AddressExpired -> return PieceStepOutcome(PieceStepResult.ADDRESS_EXPIRED, handle)
                PieceHeaderVerdict.SizeMismatch -> return PieceStepOutcome(PieceStepResult.SIZE_MISMATCH, handle)
                PieceHeaderVerdict.Retry -> return PieceStepOutcome(PieceStepResult.RETRY, handle)
            }

            val totalBytes = accepted.range.total
            val expectedBytes = accepted.expectedBytes

            // Before the first byte is on disk (or whenever server size differs), re-check room with server's number.
            if (KeepPlan.shouldRecheckRoom(rec.bytes, totalBytes, rec.got, hasPartialFile)) {
                val reservedOthers = reservedBytesByOtherActive(rec.key)
                if (!KeepPlan.hasRoomFor(storage.availableBytes(), totalBytes - rec.got, reservedOthers)) {
                    return PieceStepOutcome(PieceStepResult.FULL, handle)
                }
            }

            val disposition = conn.getHeaderField("Content-Disposition")
            val contentType = conn.contentType
            val finalPath = opened.finalPath

            var bytesRead = 0L
            var writePos = piece.start
            var reachedEof = false

            conn.inputStream.use { input ->
                val buf = ByteArray(STREAM_BUF_BYTES)

                // If the destination file does not exist yet, inspect first bytes to determine exact container type.
                if (handle == null) {
                    val probeTarget = minOf(expectedBytes, PROBE_PREFIX_BYTES.toLong()).toInt()
                    val firstChunk = ByteArray(probeTarget)
                    var firstRead = 0
                    while (firstRead < probeTarget && !worker.stopFlag.get()) {
                        val n = input.read(firstChunk, firstRead, probeTarget - firstRead)
                        if (n < 0) break
                        firstRead += n
                    }
                    if (worker.stopFlag.get()) return PieceStepOutcome(PieceStepResult.ABORTED, null)
                    if (firstRead <= 0) return PieceStepOutcome(PieceStepResult.RETRY, null)

                    val ext = KeepPlan.detectVideoExtension(
                        contentDisposition = disposition,
                        contentType = contentType,
                        firstBytes = firstChunk.copyOf(firstRead),
                        urlPath = finalPath,
                    )
                    val displayName = KeepPlan.buildAlbumFileName(
                        key = rec.key,
                        title = rec.title,
                        line = rec.line,
                        yearFromInfo = KeptStore.yearFromInfo(rec.info),
                        extension = ext,
                    )
                    val mimeType = KeepPlan.mimeForVideoExtension(ext)
                    if (worker.stopFlag.get()) return PieceStepOutcome(PieceStepResult.ABORTED, null)
                    val newUri = storage.createPendingVideo(displayName, mimeType)
                        ?: return PieceStepOutcome(PieceStepResult.FAILED, null)
                    worker.cleanupUri = newUri

                    val newHandle = storage.openVideoForWrite(newUri)
                    if (newHandle == null) {
                        storage.deleteVideo(newUri)
                        return PieceStepOutcome(PieceStepResult.FAILED, null)
                    }
                    handle = newHandle

                    val owned = synchronized(lock) {
                        val cur = records[rec.key]
                        if (!isWorkerOwnerLocked(worker, cur)) {
                            false
                        } else {
                            records[rec.key] = cur!!.copy(
                                bytes = totalBytes,
                                mediaUri = newUri,
                                displayName = displayName,
                                mimeType = mimeType,
                            )
                            true
                        }
                    }
                    if (!owned) {
                        return PieceStepOutcome(PieceStepResult.ABORTED, handle)
                    }
                    persistNow()

                    handle!!.writeAt(writePos, firstChunk, firstRead)
                    writePos += firstRead.toLong()
                    bytesRead += firstRead.toLong()
                    worker.liveGot = writePos
                }

                // Stream the rest of this exact 32 MiB piece.
                while (bytesRead < expectedBytes && !worker.stopFlag.get()) {
                    val net = networkMonitor.snapshot()
                    if (!net.online) {
                        synchronized(lock) { markWorkerStoppedLocked(worker, KeepStopReason.OFFLINE) }
                        return PieceStepOutcome(PieceStepResult.ABORTED, handle)
                    }
                    if (KeepPlan.shouldWaitForWifi(net.unmetered, currentAllowMetered(worker))) {
                        synchronized(lock) { markWorkerStoppedLocked(worker, KeepStopReason.METERED) }
                        return PieceStepOutcome(PieceStepResult.ABORTED, handle)
                    }

                    val want = minOf(buf.size.toLong(), expectedBytes - bytesRead).toInt()
                    val n = input.read(buf, 0, want)
                    if (n < 0) break
                    if (n == 0) continue
                    handle!!.writeAt(writePos, buf, n)
                    writePos += n.toLong()
                    bytesRead += n.toLong()
                    worker.liveGot = writePos

                    val nowMono = SystemClock.elapsedRealtime()
                    emitProgressIfAllowed(worker, writePos, nowMono)
                    updateNotificationIfAllowed(nowMono)
                }

                if (worker.stopFlag.get()) {
                    return PieceStepOutcome(PieceStepResult.ABORTED, handle)
                }

                // Confirm exact EOF right after expectedBytes (no extra trailing bytes allowed).
                if (bytesRead == expectedBytes) {
                    val extra = input.read()
                    reachedEof = extra == -1
                }
            }

            if (!KeepPlan.isPieceBodyValid(expectedBytes, bytesRead, reachedEof)) {
                worker.liveGot = rec.got
                return PieceStepOutcome(PieceStepResult.RETRY, handle)
            }

            // Flush finished piece to disk and persist `got` before asking for the next piece.
            handle!!.flushPiece(includeMeta = false)
            val newGot = piece.start + expectedBytes
            val updated = synchronized(lock) {
                val cur = records[rec.key]
                if (!isWorkerOwnerLocked(worker, cur)) {
                    return PieceStepOutcome(PieceStepResult.ABORTED, handle)
                }
                val next = cur!!.copy(got = newGot, bytes = totalBytes)
                records[rec.key] = next
                failureCounts.remove(rec.key)
                nextRetryAtMs.remove(rec.key)
                worker.liveGot = newGot
                next
            }
            persistNow()
            emitRecord(updated, nowMono = SystemClock.elapsedRealtime(), force = false)
            updateNotificationIfAllowed(SystemClock.elapsedRealtime())
            return PieceStepOutcome(PieceStepResult.OK, handle)
        } catch (e: IOException) {
            if (worker.stopFlag.get()) {
                return PieceStepOutcome(PieceStepResult.ABORTED, handle)
            }
            val msg = e.message.orEmpty()
            if (msg.contains("ENOSPC", ignoreCase = true) || msg.contains("No space left", ignoreCase = true)) {
                return PieceStepOutcome(PieceStepResult.FULL, handle)
            }
            worker.liveGot = rec.got
            return PieceStepOutcome(PieceStepResult.RETRY, handle)
        } finally {
            worker.currentConn = null
            try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
        }
    }

    private fun currentAllowMetered(worker: ActiveWorker): Boolean = synchronized(lock) {
        val cur = records[worker.key]
        isWorkerOwnerLocked(worker, cur) && cur?.allowMetered == true
    }

    private fun reservedBytesByOtherActive(excludeKey: String): Long = synchronized(lock) {
        var total = 0L
        for (r in records.values) {
            if (r.key == excludeKey || r.state != KeepState.COMING) continue
            val rem = if (r.bytes > 0L) (r.bytes - r.got).coerceAtLeast(0L) else KeepPlan.PIECE_BYTES
            val sum = total + rem
            total = if (sum < 0L) Long.MAX_VALUE else sum
        }
        total
    }

    // -------------------------------------------------------------------------
    // Phase 1: Assets (`picture`, `wide`, `words`) — up to 3 attempts each
    // -------------------------------------------------------------------------

    private fun fetchAssetsForRecord(worker: ActiveWorker, initial: KeptRecord) {
        val server = currentServerBaseUrl()
        val baseName = KeepPlan.assetBaseName(initial.key)
        var pictureFile = initial.pictureFile
        var wideFile = initial.wideFile
        val localWords = ArrayList(initial.wordsFiles)

        if (pictureFile == null && !initial.pictureUrl.isNullOrBlank() && !worker.stopFlag.get()) {
            val resolved = KeepPlan.resolveAssetUrl(initial.pictureUrl, server)
            if (resolved != null) {
                val fetched = fetchAssetWithRetries(worker, resolved, server, emptyMap(), MAX_IMAGE_BYTES)
                if (fetched != null) {
                    val ext = KeepPlan.detectImageExtension(fetched.contentType, fetched.bytes, fetched.finalPath)
                    val name = "$baseName.$ext"
                    if (KeepPlan.isValidKeptName(name) && writeAssetForWorker(worker, name, fetched.bytes)) {
                        pictureFile = name
                    }
                }
            }
        }

        if (wideFile == null && !initial.wideUrl.isNullOrBlank() && !worker.stopFlag.get()) {
            val resolved = KeepPlan.resolveAssetUrl(initial.wideUrl, server)
            if (resolved != null) {
                val fetched = fetchAssetWithRetries(worker, resolved, server, emptyMap(), MAX_IMAGE_BYTES)
                if (fetched != null) {
                    val ext = KeepPlan.detectImageExtension(fetched.contentType, fetched.bytes, fetched.finalPath)
                    val name = "$baseName.wide.$ext"
                    if (KeepPlan.isValidKeptName(name) && writeAssetForWorker(worker, name, fetched.bytes)) {
                        wideFile = name
                    }
                }
            }
        }

        val usedWordNames = HashSet<String>(localWords.map { it.fileName })
        for (spec in initial.wordsSpec) {
            if (worker.stopFlag.get()) break
            val resolved = KeepPlan.resolveAssetUrl(spec.url, server) ?: continue
            val fetched = fetchAssetWithRetries(worker, resolved, server, spec.headers, MAX_SUBTITLE_BYTES)
                ?: continue
            val ext = KeepPlan.detectSubtitleExtension(fetched.contentType, fetched.bytes, fetched.finalPath)
            val langToken = KeepPlan.safeLangToken(spec.language)
            var candidate = "$baseName.$langToken.$ext"
            var seq = 2
            while (candidate in usedWordNames) {
                candidate = "$baseName.$langToken.$seq.$ext"
                seq++
            }
            if (KeepPlan.isValidKeptName(candidate) && writeAssetForWorker(worker, candidate, fetched.bytes)) {
                usedWordNames.add(candidate)
                localWords.add(
                    KeptLocalWord(
                        language = spec.language,
                        label = spec.label,
                        fileName = candidate,
                    ),
                )
            }
        }

        if (worker.stopFlag.get()) {
            return
        }

        val updated = synchronized(lock) {
            val cur = records[initial.key]
            if (!isWorkerOwnerLocked(worker, cur)) return
            val next = cur!!.copy(
                assetsDone = true,
                pictureFile = pictureFile,
                wideFile = wideFile,
                wordsFiles = localWords,
                wordsSpec = emptyList(), // Drop secret headers once asset phase finishes.
            )
            records[initial.key] = next
            next
        }
        persistNow()
        emitRecord(updated, nowMono = SystemClock.elapsedRealtime(), force = true)
    }

    private fun writeAssetForWorker(worker: ActiveWorker, name: String, bytes: ByteArray): Boolean {
        synchronized(assetLock) {
            val owned = synchronized(lock) {
                if (!isWorkerOwnerLocked(worker)) {
                    false
                } else {
                    worker.cleanupAssets.add(name)
                    true
                }
            }
            if (!owned) return false
            val ok = storage.writeAssetAtomically(name, bytes)
            if (!ok) {
                worker.cleanupAssets.remove(name)
            }
            return ok
        }
    }

    private fun deleteAssetsIfUnused(
        candidates: Collection<String>,
        excludingWorker: ActiveWorker? = null,
    ) {
        if (candidates.isEmpty()) return
        synchronized(assetLock) {
            val safeToDelete = synchronized(lock) {
                val activeAssets = ArrayList<String>()
                for (w in activeWorkers.values) {
                    if (w !== excludingWorker && !w.stopFlag.get()) {
                        activeAssets.addAll(w.cleanupAssets)
                    }
                }
                val inUse = KeptStore.inUseAssetNames(records.values, activeAssets)
                KeptStore.filterDeletableAssets(candidates, inUse)
            }
            if (safeToDelete.isNotEmpty()) {
                storage.deleteAssets(safeToDelete)
            }
        }
    }

    private data class FetchedAsset(
        val bytes: ByteArray,
        val contentType: String?,
        val finalPath: String?,
    )

    private fun fetchAssetWithRetries(
        worker: ActiveWorker,
        url: String,
        serverBaseUrl: String?,
        headers: Map<String, String>,
        maxBytes: Int,
    ): FetchedAsset? {
        for (attempt in 1..KeepPlan.ASSET_MAX_ATTEMPTS) {
            if (worker.stopFlag.get()) return null
            val opened = openRedirectedConnection(
                worker = worker,
                initialUrl = url,
                serverBaseUrl = serverBaseUrl,
                rangeHeader = null,
                extraHeaders = headers,
            )
            if (opened != null && !opened.blockedRedirect && opened.conn != null) {
                val conn = opened.conn
                try {
                    val code = conn.responseCode
                    if (code == HttpURLConnection.HTTP_OK) {
                        val contentLen = conn.getHeaderField("Content-Length")?.trim()?.toLongOrNull()
                        if (contentLen == null || contentLen <= maxBytes.toLong()) {
                            val out = ByteArrayOutputStream()
                            val buf = ByteArray(16 * 1024)
                            var overflow = false
                            conn.inputStream.use { input ->
                                while (!worker.stopFlag.get()) {
                                    val n = input.read(buf)
                                    if (n < 0) break
                                    if (out.size() + n > maxBytes) {
                                        overflow = true
                                        break
                                    }
                                    out.write(buf, 0, n)
                                }
                            }
                            if (!overflow && !worker.stopFlag.get() && out.size() > 0) {
                                return FetchedAsset(out.toByteArray(), conn.contentType, opened.finalPath)
                            }
                        }
                    }
                } catch (_: Exception) {
                    // Retry up to 3 times; missing asset never stops the film.
                } finally {
                    worker.currentConn = null
                    try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                }
            }
            if (attempt < KeepPlan.ASSET_MAX_ATTEMPTS && !worker.stopFlag.get()) {
                try {
                    Thread.sleep(attempt * 500L)
                } catch (_: InterruptedException) {
                    return null
                }
            }
        }
        return null
    }

    private data class OpenedConn(
        val conn: HttpURLConnection?,
        val finalPath: String?,
        val blockedRedirect: Boolean,
    )

    private fun openRedirectedConnection(
        worker: ActiveWorker,
        initialUrl: String,
        serverBaseUrl: String?,
        rangeHeader: String?,
        extraHeaders: Map<String, String>,
    ): OpenedConn? {
        var current = initialUrl
        for (hop in 0..MAX_REDIRECTS) {
            if (worker.stopFlag.get()) return null
            if (!KeepPlan.isAllowedKeepUrl(current, serverBaseUrl)) {
                return OpenedConn(null, null, blockedRedirect = true)
            }
            val conn = try {
                (URL(current).openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = CONNECT_TIMEOUT_MS
                    readTimeout = READ_TIMEOUT_MS
                    instanceFollowRedirects = false
                    useCaches = false
                    if (rangeHeader != null) {
                        setRequestProperty("Range", rangeHeader)
                        setRequestProperty("Accept-Encoding", "identity")
                    }
                    if (extraHeaders.isNotEmpty() && KeepPlan.shouldSendHeaders(current, serverBaseUrl)) {
                        for ((k, v) in KeepPlan.filterSafeHeaders(extraHeaders)) {
                            setRequestProperty(k, v)
                        }
                    }
                }
            } catch (_: Exception) {
                return null
            }
            worker.currentConn = conn

            val code = try {
                conn.responseCode
            } catch (_: Exception) {
                worker.currentConn = null
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                return null
            }

            if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
                val location = conn.getHeaderField("Location")
                worker.currentConn = null
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
                if (location.isNullOrBlank()) return OpenedConn(null, null, blockedRedirect = true)
                current = try {
                    URI(current).resolve(location.trim()).toString()
                } catch (_: Exception) {
                    return OpenedConn(null, null, blockedRedirect = true)
                }
                continue
            }

            val path = try { URI(current).rawPath } catch (_: Exception) { null }
            return OpenedConn(conn, path, blockedRedirect = false)
        }
        return OpenedConn(null, null, blockedRedirect = true)
    }

    // -------------------------------------------------------------------------
    // State transitions, retries, events & notifications
    // -------------------------------------------------------------------------

    private fun isWorkerOwnerLocked(worker: ActiveWorker, cur: KeptRecord? = records[worker.key]): Boolean =
        KeepPlan.canWorkerWriteRecord(
            isCurrentWorkerForKey = activeWorkers[worker.key] === worker,
            workerStopped = worker.stopFlag.get(),
            workerFile = worker.file,
            recordFile = cur?.file,
        )

    private fun markWorkerStoppedLocked(worker: ActiveWorker, reason: KeepStopReason) {
        worker.stopReason = KeepPlan.mergeStopReason(worker.stopReason, reason)
        worker.stopFlag.set(true)
    }

    private fun disconnectWorkerAsync(worker: ActiveWorker) {
        val conn = worker.currentConn
        if (conn != null) {
            ioExecutor.execute {
                try { conn.disconnect() } catch (_: Exception) { /* ignore */ }
            }
        }
    }

    private fun transitionFromWorker(worker: ActiveWorker, target: KeepState, clearRetry: Boolean) {
        val key = worker.key
        val nowMono = SystemClock.elapsedRealtime()
        val updated = synchronized(lock) {
            val cur = records[key]
            if (!isWorkerOwnerLocked(worker, cur)) return
            if (!KeepPlan.canTransition(cur!!.state, target)) return
            val next = cur.copy(state = target)
            records[key] = next
            if (clearRetry) {
                failureCounts.remove(key)
                nextRetryAtMs.remove(key)
            }
            next
        }
        persistNow()
        emitRecord(updated, nowMono = nowMono, force = true)
    }

    private fun scheduleRetryFromWorker(worker: ActiveWorker) {
        val key = worker.key
        val nowMono = SystemClock.elapsedRealtime()
        val net = networkMonitor.snapshot()
        val updated = synchronized(lock) {
            val cur = records[key]
            if (!isWorkerOwnerLocked(worker, cur)) return
            val target = if (net.online && KeepPlan.shouldWaitForWifi(net.unmetered, cur!!.allowMetered)) {
                KeepState.WIFI
            } else {
                KeepState.WAITING
            }
            if (!KeepPlan.canTransition(cur!!.state, target)) return
            if (net.online && target == KeepState.WAITING) {
                val count = (failureCounts[key] ?: 0) + 1
                failureCounts[key] = count
                nextRetryAtMs[key] = nowMono + KeepPlan.retryDelayMs(count)
            } else {
                nextRetryAtMs.remove(key)
            }
            val next = cur.copy(state = target)
            records[key] = next
            next
        }
        persistNow()
        emitRecord(updated, nowMono = nowMono, force = true)
    }

    private fun emitRecord(record: KeptRecord, nowMono: Long, force: Boolean) {
        val shouldEmit = synchronized(lock) {
            throttle.shouldEmit(record.key, record.state, nowMono, force = force)
        }
        if (!shouldEmit) return
        val liveGot = synchronized(lock) {
            val w = activeWorkers[record.key]
            if (w != null && KeepPlan.canReportWorkerLiveGot(true, w.stopFlag.get(), w.file, record.file)) {
                w.liveGot
            } else {
                null
            }
        }
        val json = KeptStore.toWireJson(record, overrideGot = if (record.state == KeepState.COMING) liveGot else null)
        dispatchToListeners(json)
    }

    private fun emitProgressIfAllowed(worker: ActiveWorker, liveGot: Long, nowMono: Long) {
        val key = worker.key
        val rec: KeptRecord = synchronized(lock) {
            val cur = records[key]
            if (!isWorkerOwnerLocked(worker, cur)) return
            if (cur!!.state != KeepState.COMING) return
            if (!throttle.shouldEmit(key, cur.state, nowMono, force = false)) return
            cur
        }
        val json = KeptStore.toWireJson(rec, overrideGot = liveGot)
        dispatchToListeners(json)
    }

    private fun dispatchToListeners(json: String) {
        for (listener in listeners) {
            try {
                listener(json)
            } catch (_: Exception) { /* isolate */ }
        }
    }

    private fun updateNotificationIfAllowed(nowMono: Long) {
        val host: KeepTransferHost
        val summary: KeepTransferSummary
        synchronized(lock) {
            host = attachedHost ?: return
            if (nowMono - lastNotifUpdateMs < NOTIF_UPDATE_MIN_MS) return
            summary = buildSummaryLocked() ?: return
            lastNotifUpdateMs = nowMono
        }
        host.updateNotification(summary)
    }

    private fun maybePushNotification(host: KeepTransferHost, summary: KeepTransferSummary, force: Boolean) {
        val nowMono = SystemClock.elapsedRealtime()
        synchronized(lock) {
            if (!force && nowMono - lastNotifUpdateMs < NOTIF_UPDATE_MIN_MS) return
            lastNotifUpdateMs = nowMono
        }
        host.updateNotification(summary)
    }

    private fun buildSummaryLocked(): KeepTransferSummary? {
        var firstTitle = ""
        var count = 0
        var totalBytes = 0L
        var gotBytes = 0L
        var allKnown = true
        for (rec in records.values) {
            if (rec.state != KeepState.COMING && rec.state != KeepState.WAITING) continue
            count++
            if (firstTitle.isEmpty()) {
                firstTitle = rec.title.ifBlank { rec.displayName?.substringBeforeLast('.') ?: "" }
            }
            val w = activeWorkers[rec.key]
            val live = if (w != null && KeepPlan.canReportWorkerLiveGot(true, w.stopFlag.get(), w.file, rec.file)) {
                w.liveGot
            } else {
                rec.got
            }
            if (rec.bytes > 0L) {
                totalBytes += rec.bytes
                gotBytes += live.coerceIn(0L, rec.bytes)
            } else {
                allKnown = false
            }
        }
        if (count == 0) return null
        return KeepTransferSummary(
            title = firstTitle,
            extraCount = (count - 1).coerceAtLeast(0),
            totalBytes = if (allKnown) totalBytes else 0L,
            gotBytes = if (allKnown) gotBytes else 0L,
        )
    }

    companion object {
        private const val SHELL_PREFS_NAME = "couch_shell"
        private const val KEY_SERVER_URL = "server_url"
        private const val CONNECT_TIMEOUT_MS = 15_000
        private const val READ_TIMEOUT_MS = 30_000
        private const val MAX_REDIRECTS = 5
        private const val STREAM_BUF_BYTES = 64 * 1024
        private const val PROBE_PREFIX_BYTES = 4096
        private const val MAX_IMAGE_BYTES = 10 * 1024 * 1024
        private const val MAX_SUBTITLE_BYTES = 10 * 1024 * 1024
        private const val NOTIF_UPDATE_MIN_MS = 900L
        private const val GALLERY_CHECK_MIN_INTERVAL_MS = 2_000L

        @Volatile
        private var instance: KeepManager? = null

        fun peekIfCreated(): KeepManager? = instance

        fun get(context: Context): KeepManager {
            instance?.let { return it }
            return synchronized(this) {
                instance ?: KeepManager(context.applicationContext).also { instance = it }
            }
        }
    }
}
