package org.couch.shell

import android.app.PendingIntent
import android.app.UiModeManager
import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.content.res.Configuration
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.core.content.pm.PackageInfoCompat
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Self-updater for Couch on Android (from the owner's own Couch server, no store).
 *
 * - Checks <server>/app/android.json every time the app is opened (not twice within ten minutes),
 *   and every 6 hours while open.
 * - Transient server errors (no answer, 5xx, HTML instead of JSON) retry every 15 minutes
 *   up to 4 times before falling back to daily.
 * - Asks the "install unknown apps" permission once at the very first start right after the
 *   server answers (before the page gets focus); if "Later" or ungranted, asks again only
 *   when a verified update is waiting, at most once a week, never during playback.
 * - Verifies exact size, SHA-256, runtime packageName, strictly higher versionCode, and exact
 *   same signing certificate via PackageManager before touching PackageInstaller.
 * - Android 12+: commits quietly (USER_ACTION_NOT_REQUIRED) in background when nothing plays
 *   (on TV right away; on phones/tablets via JobScheduler only after 30 minutes in background
 *   with nothing loaded in the player and no PiP window open, re-checked before installing);
 *   if Android answers STATUS_PENDING_USER_ACTION anyway, abandons the session and falls back
 *   to the system prompt on next foreground open for that version (trying quiet again on the next version).
 * - Somebody can also ask for it (lookNow): then it looks at once, and Android itself asks and installs,
 *   because an app that quietly replaces itself while it is open just disappears.
 */
class AppUpdater(
    private val context: Context,
    private val isTv: Boolean,
    private val isPlaybackActive: () -> Boolean,
    private val hasLoadedMedia: () -> Boolean = isPlaybackActive,
    private val isInPictureInPicture: () -> Boolean = { false },
    private val onNeedInstallPermission: () -> Unit,
) {
    companion object {
        private const val PREFS_NAME = "couch_shell_updater"
        private const val KEY_LAST_GOOD_CHECK_MS = "last_good_check_ms"
        private const val KEY_LAST_ATTEMPT_MS = "last_attempt_ms"
        private const val KEY_TRANSIENT_FAILURES = "transient_failures"
        private const val KEY_DECLINED_UNTIL_MS = "declined_until_ms"
        private const val KEY_LAST_USER_PROMPT_MS = "last_user_prompt_ms"
        private const val KEY_ASKED_VERSION = "asked_version"
        private const val KEY_FIRST_PERM_DONE = "first_perm_done"
        private const val KEY_LAST_PERM_PROMPT_MS = "last_perm_prompt_ms"
        private const val KEY_PERM_SETTINGS_UNAVAILABLE = "perm_settings_unavailable"
        private const val KEY_QUIET_BLOCKED_VERSION = "quiet_blocked_version"
        private const val KEY_PENDING_VERSION = "pending_version"
        private const val KEY_PENDING_VERSION_NAME = "pending_version_name"
        private const val KEY_PENDING_MANIFEST = "pending_manifest"
        private const val KEY_PHONE_BG_SINCE_MS = "phone_bg_since_ms"

        private const val QUIET_INSTALL_JOB_ID = 1501
        private const val NETWORK_TIMEOUT_MS = 10_000
        private const val DOWNLOAD_READ_TIMEOUT_MS = 30_000
        private const val MAX_REDIRECTS = 5

        private val installing = AtomicBoolean(false)

        // Live process state for phone quiet-install checks (defaults match a freshly woken background job).
        @Volatile
        private var phoneInForeground: Boolean = false
        @Volatile
        private var phoneInPip: Boolean = false
        @Volatile
        private var phoneHasLoadedMedia: Boolean = false

        fun pendingApkFile(context: Context): File =
            File(File(context.applicationContext.filesDir, "updates"), "pending.apk")

        fun clearPendingArtifacts(context: Context) {
            val appCtx = context.applicationContext
            cancelPhoneQuietInstallJob(appCtx)
            try {
                pendingApkFile(appCtx).delete()
                File(File(appCtx.filesDir, "updates"), "pending.apk.tmp").delete()
            } catch (_: Exception) { /* ignore */ }
            appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_PENDING_VERSION)
                .remove(KEY_PENDING_VERSION_NAME)
                .remove(KEY_PENDING_MANIFEST)
                .apply()
        }

        fun recordDeclinedForWeek(context: Context, versionCode: Long) {
            val now = System.currentTimeMillis()
            val until = now + UpdatePolicy.WEEK_COOLDOWN_MS
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putLong(KEY_DECLINED_UNTIL_MS, until)
                .putLong(KEY_LAST_USER_PROMPT_MS, now)
                .putLong(KEY_ASKED_VERSION, versionCode)
                .apply()
        }

        fun recordUserInstallPromptShown(context: Context, versionCode: Long) {
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putLong(KEY_LAST_USER_PROMPT_MS, System.currentTimeMillis())
                .putLong(KEY_ASKED_VERSION, versionCode)
                .apply()
        }

        fun recordQuietBlockedForVersion(context: Context, versionCode: Long) {
            val appCtx = context.applicationContext
            cancelPhoneQuietInstallJob(appCtx)
            appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putLong(KEY_QUIET_BLOCKED_VERSION, versionCode)
                .apply()
        }

        fun isUpdatesAllowed(context: Context): Boolean {
            val appCtx = context.applicationContext
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                try {
                    appCtx.packageManager.canRequestPackageInstalls()
                } catch (_: Exception) {
                    false
                }
            } else {
                true
            }
        }

        fun installedVersionCode(context: Context): Long {
            val appCtx = context.applicationContext
            return try {
                val info = appCtx.packageManager.getPackageInfo(appCtx.packageName, 0)
                PackageInfoCompat.getLongVersionCode(info)
            } catch (_: Exception) {
                Long.MAX_VALUE
            }
        }

        fun loadVerifiedPending(context: Context): Pair<File, UpdateManifest>? {
            val appCtx = context.applicationContext
            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val raw = prefs.getString(KEY_PENDING_MANIFEST, null) ?: return null
            val manifest = UpdateVerifier.parseManifest(raw) ?: return null
            if (manifest.versionCode <= installedVersionCode(appCtx)) {
                clearPendingArtifacts(appCtx)
                return null
            }
            val file = pendingApkFile(appCtx)
            if (!UpdateVerifier.verifyFileSizeAndSha256(file, manifest.size, manifest.sha256) ||
                !UpdateVerifier.verifyApkWithPackageManager(appCtx, file, manifest)
            ) {
                clearPendingArtifacts(appCtx)
                return null
            }
            return file to manifest
        }

        fun cancelPhoneQuietInstallJob(context: Context) {
            try {
                val scheduler = context.applicationContext.getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler
                scheduler?.cancel(QUIET_INSTALL_JOB_ID)
            } catch (_: Exception) { /* ignore */ }
        }

        fun schedulePhoneQuietInstallJob(context: Context, minLatencyMs: Long) {
            try {
                val appCtx = context.applicationContext
                val scheduler = appCtx.getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler ?: return
                val job = JobInfo.Builder(
                    QUIET_INSTALL_JOB_ID,
                    ComponentName(appCtx, QuietUpdateJobService::class.java),
                )
                    .setMinimumLatency(minLatencyMs.coerceAtLeast(1_000L))
                    .build()
                scheduler.schedule(job)
            } catch (_: Exception) { /* ignore */ }
        }

        private fun abandonStaleSessions(installer: PackageInstaller) {
            try {
                for (info in installer.mySessions) {
                    if (!info.isActive) {
                        try {
                            installer.abandonSession(info.sessionId)
                        } catch (_: Exception) { /* ignore */ }
                    }
                }
            } catch (_: Exception) { /* ignore */ }
        }

        fun commitPackageInstallerSession(
            context: Context,
            apkFile: File,
            manifest: UpdateManifest,
            silentMode: Boolean,
        ) {
            val appCtx = context.applicationContext
            val installer = appCtx.packageManager.packageInstaller
            abandonStaleSessions(installer)

            val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
            params.setAppPackageName(appCtx.packageName)
            params.setSize(apkFile.length())
            if (silentMode && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
            }

            val sessionId = installer.createSession(params)
            var committed = false
            try {
                installer.openSession(sessionId).use { session ->
                    FileInputStream(apkFile).use { input ->
                        session.openWrite("couch-update.apk", 0L, apkFile.length()).use { out ->
                            val buf = ByteArray(16 * 1024)
                            while (true) {
                                val n = input.read(buf)
                                if (n <= 0) break
                                out.write(buf, 0, n)
                            }
                            session.fsync(out)
                        }
                    }

                    val callbackIntent = Intent(appCtx, UpdateInstallReceiver::class.java).apply {
                        action = UpdateInstallReceiver.actionInstallResult(appCtx)
                        putExtra(UpdateInstallReceiver.EXTRA_SILENT_MODE, silentMode)
                        putExtra(UpdateInstallReceiver.EXTRA_SESSION_ID, sessionId)
                        putExtra(UpdateInstallReceiver.EXTRA_VERSION_CODE, manifest.versionCode)
                    }
                    val piFlags = PendingIntent.FLAG_UPDATE_CURRENT or
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
                    val sender = PendingIntent.getBroadcast(appCtx, sessionId, callbackIntent, piFlags).intentSender
                    session.commit(sender)
                    committed = true
                }
            } finally {
                if (!committed) {
                    try { installer.abandonSession(sessionId) } catch (_: Exception) { /* ignore */ }
                }
            }
        }

        /**
         * Re-checks all phone quiet-install guards when QuietUpdateJobService fires, then
         * commits quietly on a background thread. Returns true if async work was started.
         */
        fun runScheduledPhoneQuietInstall(context: Context, onFinished: () -> Unit): Boolean {
            val appCtx = context.applicationContext
            val uiMode = appCtx.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
            if (uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION) return false

            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val now = System.currentTimeMillis()
            val bgSince = prefs.getLong(KEY_PHONE_BG_SINCE_MS, 0L)
            val bgDurationMs = if (bgSince > 0L && now >= bgSince) now - bgSince else 0L
            val loaded = phoneHasLoadedMedia
            val fastBlocking = KeepManager.peekIfCreated()?.blocksQuietUpdateFast() == true
            val action = UpdatePolicy.decideInstallAction(
                isTv = false,
                sdkInt = Build.VERSION.SDK_INT,
                inForeground = phoneInForeground,
                isPlaybackActive = loaded,
                hasLoadedMedia = loaded,
                inPictureInPicture = phoneInPip,
                backgroundDurationMs = bgDurationMs,
                canRequestInstalls = isUpdatesAllowed(appCtx),
                pendingVersionCode = prefs.getLong(KEY_PENDING_VERSION, -1L),
                installedVersionCode = installedVersionCode(appCtx),
                quietBlockedVersion = prefs.getLong(KEY_QUIET_BLOCKED_VERSION, -1L),
                declinedUntilMs = prefs.getLong(KEY_DECLINED_UNTIL_MS, 0L),
                lastUserPromptMs = prefs.getLong(KEY_LAST_USER_PROMPT_MS, 0L),
                promptedThisLaunch = false,
                nowMs = now,
                hasBlockingTransfer = fastBlocking,
            )
            if (action == InstallAction.SCHEDULE_QUIET) {
                schedulePhoneQuietInstallJob(appCtx, UpdatePolicy.phoneQuietInstallDelayMs(bgDurationMs, fastBlocking))
                return false
            }
            if (action != InstallAction.COMMIT_QUIET) return false
            if (!installing.compareAndSet(false, true)) return false

            Thread {
                try {
                    val blocking = KeepManager.get(appCtx).blocksQuietUpdate()
                    val nowBg = System.currentTimeMillis()
                    val bgCurSince = prefs.getLong(KEY_PHONE_BG_SINCE_MS, 0L)
                    val bgCurDur = if (bgCurSince > 0L && nowBg >= bgCurSince) nowBg - bgCurSince else 0L
                    val recheck = UpdatePolicy.decideInstallAction(
                        isTv = false,
                        sdkInt = Build.VERSION.SDK_INT,
                        inForeground = phoneInForeground,
                        isPlaybackActive = phoneHasLoadedMedia,
                        hasLoadedMedia = phoneHasLoadedMedia,
                        inPictureInPicture = phoneInPip,
                        backgroundDurationMs = bgCurDur,
                        canRequestInstalls = isUpdatesAllowed(appCtx),
                        pendingVersionCode = prefs.getLong(KEY_PENDING_VERSION, -1L),
                        installedVersionCode = installedVersionCode(appCtx),
                        quietBlockedVersion = prefs.getLong(KEY_QUIET_BLOCKED_VERSION, -1L),
                        declinedUntilMs = prefs.getLong(KEY_DECLINED_UNTIL_MS, 0L),
                        lastUserPromptMs = prefs.getLong(KEY_LAST_USER_PROMPT_MS, 0L),
                        promptedThisLaunch = false,
                        nowMs = nowBg,
                        hasBlockingTransfer = blocking,
                    )
                    if (recheck == InstallAction.SCHEDULE_QUIET) {
                        schedulePhoneQuietInstallJob(appCtx, UpdatePolicy.phoneQuietInstallDelayMs(bgCurDur, blocking))
                        return@Thread
                    }
                    if (recheck != InstallAction.COMMIT_QUIET) return@Thread

                    val staged = loadVerifiedPending(appCtx) ?: return@Thread
                    val bgStillSince = prefs.getLong(KEY_PHONE_BG_SINCE_MS, 0L)
                    val stillEligible = !phoneInForeground &&
                        !phoneInPip &&
                        !phoneHasLoadedMedia &&
                        bgStillSince > 0L &&
                        (System.currentTimeMillis() - bgStillSince) >= UpdatePolicy.PHONE_QUIET_BG_DELAY_MS
                    if (!stillEligible) return@Thread
                    if (KeepManager.get(appCtx).blocksQuietUpdate()) {
                        val dur = (System.currentTimeMillis() - bgStillSince).coerceAtLeast(0L)
                        schedulePhoneQuietInstallJob(appCtx, UpdatePolicy.phoneQuietInstallDelayMs(dur, hasBlockingTransfer = true))
                        return@Thread
                    }
                    commitPackageInstallerSession(appCtx, staged.first, staged.second, silentMode = true)
                } catch (_: Throwable) {
                    // Silent failure; retried on next background window.
                } finally {
                    installing.set(false)
                    onFinished()
                }
            }.start()
            return true
        }
    }

    private enum class CheckOutcome { NEWEST, STAGED, FAILED }

    private sealed class FetchResult {
        data class Ok(val text: String) : FetchResult()
        object NotFound : FetchResult()
        object TransientError : FetchResult()
    }

    private val appCtx = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val checking = AtomicBoolean(false)

    @Volatile
    private var currentServerBase: String? = null
    @Volatile
    private var inForeground: Boolean = false
    @Volatile
    private var promptedThisLaunch: Boolean = false

    /** Who is waiting for an answer after pressing "look for updates". Main thread only. */
    private var asker: ((String) -> Unit)? = null
    /** They were sent to the settings of Android to allow it, so go on when they are back. */
    private var installWhenAllowed: Boolean = false

    private val checkTicker = Runnable {
        val server = currentServerBase
        if (!server.isNullOrBlank()) {
            triggerCheckIfDue(server, force = false)
        }
    }

    fun startForServer(serverBaseUrl: String) {
        currentServerBase = serverBaseUrl.trimEnd('/')
        scheduleNextTicker()
        triggerCheckIfDue(currentServerBase!!, force = dueOnOpen())
    }

    /**
     * Called right after the server answers on launch, before the web page gets focus.
     * Returns true if the one-time first-start permission overlay was triggered.
     */
    fun maybePromptPermissionOnFirstServerReady(): Boolean {
        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val shouldAsk = UpdatePolicy.shouldShowInstallPermissionPrompt(
            canRequestInstalls = isUpdatesAllowed(),
            settingsUnavailable = prefs.getBoolean(KEY_PERM_SETTINGS_UNAVAILABLE, false),
            isPlaybackActive = isPlaybackActive(),
            firstStartPromptDone = prefs.getBoolean(KEY_FIRST_PERM_DONE, false),
            isFirstServerReady = true,
            hasWaitingUpdate = waitingVersionName() != null,
            lastPromptMs = prefs.getLong(KEY_LAST_PERM_PROMPT_MS, 0L),
            nowMs = now,
        )
        if (!shouldAsk) return false
        prefs.edit()
            .putBoolean(KEY_FIRST_PERM_DONE, true)
            .putLong(KEY_LAST_PERM_PROMPT_MS, now)
            .apply()
        onNeedInstallPermission()
        return true
    }

    fun onHostStart() {
        if (!isTv) {
            phoneInForeground = true
            phoneInPip = isInPictureInPicture()
            phoneHasLoadedMedia = hasLoadedMedia()
            appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_PHONE_BG_SINCE_MS)
                .apply()
            cancelPhoneQuietInstallJob(appCtx)
        }
    }

    fun onForeground() {
        inForeground = true
        if (!isTv) {
            phoneInForeground = true
            phoneInPip = isInPictureInPicture()
            phoneHasLoadedMedia = hasLoadedMedia()
            appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_PHONE_BG_SINCE_MS)
                .apply()
            cancelPhoneQuietInstallJob(appCtx)
        }
        // Re-check install permission every time the app comes to the front.
        val allowed = isUpdatesAllowed()
        val server = currentServerBase
        if (!server.isNullOrBlank()) {
            triggerCheckIfDue(server, force = dueOnOpen())
            scheduleNextTicker()
        }
        if (allowed && installWhenAllowed) {
            installWhenAllowed = false
            installWithSystemPrompt()
        } else if (allowed) {
            maybeActOnStagedUpdate()
        } else {
            maybePromptPermissionIfUpdateWaiting()
        }
    }

    fun onPipChanged(inPip: Boolean) {
        if (isTv) return
        phoneInPip = inPip
        if (inPip) {
            appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .remove(KEY_PHONE_BG_SINCE_MS)
                .apply()
            cancelPhoneQuietInstallJob(appCtx)
        }
    }

    fun onLoadedMediaChanged(loaded: Boolean) {
        if (isTv) return
        phoneHasLoadedMedia = loaded
        if (loaded) {
            cancelPhoneQuietInstallJob(appCtx)
        }
    }

    /**
     * Somebody pressed "look for updates". Tells what comes of it, in this order: "coming" when there is a newer app,
     * then "ready" (Android asks whether it may be installed), or "newest", or "failed". Main thread only.
     */
    fun lookNow(report: (String) -> Unit) {
        val server = currentServerBase
        if (server.isNullOrBlank()) {
            report("failed")
            return
        }
        asker = report
        triggerCheckIfDue(server, force = true)
    }

    private fun answerAsker(outcome: CheckOutcome) {
        val report = asker ?: return
        asker = null
        when (outcome) {
            CheckOutcome.NEWEST -> report("newest")
            CheckOutcome.FAILED -> report("failed")
            CheckOutcome.STAGED -> {
                report("ready")
                if (isUpdatesAllowed()) {
                    installWithSystemPrompt()
                } else {
                    installWhenAllowed = true
                    onNeedInstallPermission()
                }
            }
        }
    }

    private fun installWithSystemPrompt() {
        if (!inForeground || isPlaybackActive() || !installing.compareAndSet(false, true)) return
        Thread {
            try {
                val staged = loadVerifiedPending(appCtx) ?: return@Thread
                commitPackageInstallerSession(appCtx, staged.first, staged.second, silentMode = false)
            } catch (_: Throwable) {
                // Stays staged; the next press or the next quiet moment tries again.
            } finally {
                installing.set(false)
            }
        }.start()
    }

    fun onBackground() {
        inForeground = false
        if (!isTv) {
            val loaded = hasLoadedMedia()
            val inPip = isInPictureInPicture()
            phoneInForeground = false
            phoneHasLoadedMedia = loaded
            phoneInPip = inPip
            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            if (!loaded && !inPip) {
                prefs.edit().putLong(KEY_PHONE_BG_SINCE_MS, System.currentTimeMillis()).apply()
            } else {
                prefs.edit().remove(KEY_PHONE_BG_SINCE_MS).apply()
                cancelPhoneQuietInstallJob(appCtx)
            }
        }
        maybeActOnStagedUpdate()
    }

    fun onInstallPermissionDismissed() {
        installWhenAllowed = false
        val now = System.currentTimeMillis()
        appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_FIRST_PERM_DONE, true)
            .putLong(KEY_LAST_PERM_PROMPT_MS, now)
            .apply()
    }

    fun onInstallPermissionOpened() {
        val now = System.currentTimeMillis()
        appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_FIRST_PERM_DONE, true)
            .putLong(KEY_LAST_PERM_PROMPT_MS, now)
            .apply()
    }

    fun onInstallSettingsUnavailable() {
        val now = System.currentTimeMillis()
        appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_FIRST_PERM_DONE, true)
            .putBoolean(KEY_PERM_SETTINGS_UNAVAILABLE, true)
            .putLong(KEY_LAST_PERM_PROMPT_MS, now)
            .apply()
    }

    fun isUpdatesAllowed(): Boolean = isUpdatesAllowed(appCtx)

    fun waitingVersionName(): String? {
        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val pendingVer = prefs.getLong(KEY_PENDING_VERSION, -1L)
        if (pendingVer <= installedVersionCode()) return null
        if (!pendingApkFile(appCtx).isFile) return null
        return prefs.getString(KEY_PENDING_VERSION_NAME, null)?.takeIf { it.isNotBlank() }
    }

    fun release() {
        mainHandler.removeCallbacks(checkTicker)
    }

    private fun readScheduleState(): CheckScheduleState {
        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return CheckScheduleState(
            lastGoodCheckMs = prefs.getLong(KEY_LAST_GOOD_CHECK_MS, 0L),
            lastAttemptMs = prefs.getLong(KEY_LAST_ATTEMPT_MS, 0L),
            transientFailures = prefs.getInt(KEY_TRANSIENT_FAILURES, 0),
        )
    }

    private fun writeScheduleState(state: CheckScheduleState) {
        appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putLong(KEY_LAST_GOOD_CHECK_MS, state.lastGoodCheckMs)
            .putLong(KEY_LAST_ATTEMPT_MS, state.lastAttemptMs)
            .putInt(KEY_TRANSIENT_FAILURES, state.transientFailures)
            .apply()
    }

    private fun scheduleNextTicker() {
        mainHandler.removeCallbacks(checkTicker)
        if (currentServerBase.isNullOrBlank()) return
        val delay = UpdatePolicy.msUntilNextCheck(readScheduleState(), System.currentTimeMillis())
            .coerceAtLeast(1_000L)
        mainHandler.postDelayed(checkTicker, delay)
    }

    private fun installedVersionCode(): Long = installedVersionCode(appCtx)

    private fun dueOnOpen(): Boolean =
        UpdatePolicy.shouldCheckOnOpen(readScheduleState(), System.currentTimeMillis())

    private fun triggerCheckIfDue(serverBaseUrl: String, force: Boolean) {
        val now = System.currentTimeMillis()
        val state = readScheduleState()
        if (!force && !UpdatePolicy.shouldCheckNow(state, now)) return
        if (!checking.compareAndSet(false, true)) return

        Thread {
            var outcome = CheckOutcome.FAILED
            try {
                outcome = runCheckLocked(serverBaseUrl)
            } catch (_: Throwable) {
                val cur = readScheduleState()
                writeScheduleState(UpdatePolicy.onTransientFailure(cur, System.currentTimeMillis()))
            } finally {
                checking.set(false)
                mainHandler.post {
                    scheduleNextTicker()
                    when {
                        asker != null -> answerAsker(outcome)
                        outcome != CheckOutcome.STAGED -> Unit
                        isUpdatesAllowed() -> maybeActOnStagedUpdate()
                        else -> maybePromptPermissionIfUpdateWaiting()
                    }
                }
            }
        }.start()
    }

    private fun runCheckLocked(serverBaseUrl: String): CheckOutcome {
        val now = System.currentTimeMillis()
        val curState = readScheduleState()
        val manifestUrl = "$serverBaseUrl/app/android.json"
        if (!UpdateVerifier.isAllowedUpdateUrl(serverBaseUrl, manifestUrl)) {
            writeScheduleState(UpdatePolicy.onHardFailure(curState, now))
            return CheckOutcome.FAILED
        }

        val fetched = fetchTextStrict(serverBaseUrl, manifestUrl)
        val jsonText = when (fetched) {
            is FetchResult.Ok -> fetched.text
            FetchResult.NotFound -> {
                // Server answered cleanly that no Android manifest is hosted yet.
                writeScheduleState(UpdatePolicy.onGoodCheck(now))
                return CheckOutcome.NEWEST
            }
            FetchResult.TransientError -> {
                writeScheduleState(UpdatePolicy.onTransientFailure(curState, now))
                return CheckOutcome.FAILED
            }
        }

        val manifest = UpdateVerifier.parseManifest(jsonText)
        if (manifest == null) {
            // HTML proxy page or half-written response instead of valid JSON: retry in 15 min.
            writeScheduleState(UpdatePolicy.onTransientFailure(curState, now))
            return CheckOutcome.FAILED
        }

        // Manifest parsed cleanly from the server -> record a good check (6-hour normal cadence).
        writeScheduleState(UpdatePolicy.onGoodCheck(now))

        val currentVersion = installedVersionCode()
        if (manifest.versionCode <= currentVersion) {
            clearPendingArtifacts(appCtx)
            return CheckOutcome.NEWEST
        }
        mainHandler.post { asker?.invoke("coming") }

        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val pendingFile = pendingApkFile(appCtx)
        val alreadyStaged = prefs.getLong(KEY_PENDING_VERSION, -1L) == manifest.versionCode &&
            UpdateVerifier.verifyFileSizeAndSha256(pendingFile, manifest.size, manifest.sha256) &&
            UpdateVerifier.verifyApkWithPackageManager(appCtx, pendingFile, manifest)

        if (!alreadyStaged) {
            val apkUrl = "$serverBaseUrl/app/${manifest.file}"
            if (!UpdateVerifier.isAllowedUpdateUrl(serverBaseUrl, apkUrl)) return CheckOutcome.FAILED

            val dir = File(appCtx.filesDir, "updates")
            if (!dir.exists()) dir.mkdirs()
            val tmpFile = File(dir, "pending.apk.tmp")
            tmpFile.delete()

            val downloadStatus = downloadFileStrict(serverBaseUrl, apkUrl, tmpFile, manifest.size)
            if (downloadStatus == DownloadStatus.TRANSIENT_ERROR) {
                tmpFile.delete()
                writeScheduleState(UpdatePolicy.onTransientFailure(curState, System.currentTimeMillis()))
                return CheckOutcome.FAILED
            }
            if (downloadStatus != DownloadStatus.OK ||
                !UpdateVerifier.verifyFileSizeAndSha256(tmpFile, manifest.size, manifest.sha256) ||
                !UpdateVerifier.verifyApkWithPackageManager(appCtx, tmpFile, manifest)
            ) {
                tmpFile.delete()
                return CheckOutcome.FAILED
            }

            pendingFile.delete()
            if (!tmpFile.renameTo(pendingFile)) {
                tmpFile.delete()
                return CheckOutcome.FAILED
            }

            prefs.edit()
                .putLong(KEY_PENDING_VERSION, manifest.versionCode)
                .putString(KEY_PENDING_VERSION_NAME, manifest.versionName)
                .putString(KEY_PENDING_MANIFEST, jsonText)
                .apply()
        }
        return CheckOutcome.STAGED
    }

    private fun maybePromptPermissionIfUpdateWaiting() {
        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val waiting = waitingVersionName() != null
        val shouldAsk = UpdatePolicy.shouldShowInstallPermissionPrompt(
            canRequestInstalls = isUpdatesAllowed(),
            settingsUnavailable = prefs.getBoolean(KEY_PERM_SETTINGS_UNAVAILABLE, false),
            isPlaybackActive = isPlaybackActive(),
            firstStartPromptDone = prefs.getBoolean(KEY_FIRST_PERM_DONE, false),
            isFirstServerReady = false,
            hasWaitingUpdate = waiting,
            lastPromptMs = prefs.getLong(KEY_LAST_PERM_PROMPT_MS, 0L),
            nowMs = now,
        )
        if (!shouldAsk || !inForeground) return
        prefs.edit()
            .putBoolean(KEY_FIRST_PERM_DONE, true)
            .putLong(KEY_LAST_PERM_PROMPT_MS, now)
            .apply()
        onNeedInstallPermission()
    }

    private fun maybeActOnStagedUpdate() {
        val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val pendingVersion = prefs.getLong(KEY_PENDING_VERSION, -1L)
        val now = System.currentTimeMillis()
        val loaded = if (isTv) isPlaybackActive() else hasLoadedMedia()
        val inPip = if (isTv) false else isInPictureInPicture()
        val bgSince = if (isTv) 0L else prefs.getLong(KEY_PHONE_BG_SINCE_MS, 0L)
        val bgDurationMs = if (!isTv && !inForeground && bgSince > 0L && now >= bgSince) {
            now - bgSince
        } else {
            0L
        }
        val fastBlocking = if (isTv) false else KeepManager.peekIfCreated()?.blocksQuietUpdateFast() == true
        val askedVersion = prefs.getLong(KEY_ASKED_VERSION, -1L)
        val action = UpdatePolicy.decideInstallAction(
            isTv = isTv,
            sdkInt = Build.VERSION.SDK_INT,
            inForeground = inForeground,
            isPlaybackActive = isPlaybackActive(),
            hasLoadedMedia = loaded,
            inPictureInPicture = inPip,
            backgroundDurationMs = bgDurationMs,
            canRequestInstalls = isUpdatesAllowed(),
            pendingVersionCode = pendingVersion,
            installedVersionCode = installedVersionCode(),
            quietBlockedVersion = prefs.getLong(KEY_QUIET_BLOCKED_VERSION, -1L),
            declinedUntilMs = UpdatePolicy.silenceFor(pendingVersion, askedVersion, prefs.getLong(KEY_DECLINED_UNTIL_MS, 0L)),
            lastUserPromptMs = UpdatePolicy.silenceFor(pendingVersion, askedVersion, prefs.getLong(KEY_LAST_USER_PROMPT_MS, 0L)),
            promptedThisLaunch = promptedThisLaunch,
            nowMs = now,
            hasBlockingTransfer = fastBlocking,
        )
        if (action == InstallAction.NONE) {
            if (!isTv && (inForeground || inPip || loaded)) {
                cancelPhoneQuietInstallJob(appCtx)
            }
            return
        }
        if (action == InstallAction.SCHEDULE_QUIET) {
            val delay = UpdatePolicy.phoneQuietInstallDelayMs(bgDurationMs, fastBlocking)
            schedulePhoneQuietInstallJob(appCtx, delay)
            return
        }
        if (!installing.compareAndSet(false, true)) return

        val silentMode = action == InstallAction.COMMIT_QUIET
        Thread {
            try {
                val staged = loadVerifiedPending(appCtx) ?: return@Thread
                if (isPlaybackActive()) return@Thread
                if (!isTv && silentMode && (hasLoadedMedia() || isInPictureInPicture())) return@Thread
                if (silentMode && inForeground) return@Thread
                if (!silentMode && !inForeground) return@Thread
                if (!isTv && silentMode && KeepManager.get(appCtx).blocksQuietUpdate()) {
                    val bgStillSince = prefs.getLong(KEY_PHONE_BG_SINCE_MS, 0L)
                    val bgDur = if (bgStillSince > 0L) (System.currentTimeMillis() - bgStillSince).coerceAtLeast(0L) else 0L
                    schedulePhoneQuietInstallJob(appCtx, UpdatePolicy.phoneQuietInstallDelayMs(bgDur, hasBlockingTransfer = true))
                    return@Thread
                }
                if (!silentMode) promptedThisLaunch = true
                commitPackageInstallerSession(appCtx, staged.first, staged.second, silentMode = silentMode)
            } catch (_: Throwable) {
                // Silent failure; retried on next cadence.
            } finally {
                installing.set(false)
            }
        }.start()
    }

    private sealed class OpenConnResult {
        data class Ok(val conn: HttpURLConnection) : OpenConnResult()
        object NotFound : OpenConnResult()
        object TransientError : OpenConnResult()
        object Blocked : OpenConnResult()
    }

    private enum class DownloadStatus {
        OK,
        TRANSIENT_ERROR,
        FAILED,
    }

    private fun openStrictConnection(serverBaseUrl: String, initialUrl: String, readTimeoutMs: Int): OpenConnResult {
        var current = initialUrl
        for (hop in 0..MAX_REDIRECTS) {
            if (!UpdateVerifier.isAllowedUpdateUrl(serverBaseUrl, current)) return OpenConnResult.Blocked
            val conn = try {
                (URL(current).openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = NETWORK_TIMEOUT_MS
                    readTimeout = readTimeoutMs
                    instanceFollowRedirects = false
                    useCaches = false
                }
            } catch (_: Exception) {
                return OpenConnResult.TransientError
            }
            val code = try {
                conn.responseCode
            } catch (_: Exception) {
                conn.disconnect()
                return OpenConnResult.TransientError
            }
            if (code in 300..399) {
                val loc = conn.getHeaderField("Location")
                conn.disconnect()
                if (loc.isNullOrBlank()) return OpenConnResult.TransientError
                current = try {
                    URI(current).resolve(loc).toString()
                } catch (_: Exception) {
                    return OpenConnResult.Blocked
                }
                continue
            }
            if (code == HttpURLConnection.HTTP_OK) return OpenConnResult.Ok(conn)
            conn.disconnect()
            return if (code == HttpURLConnection.HTTP_NOT_FOUND) {
                OpenConnResult.NotFound
            } else if (code >= 500 || code == 408 || code == 429) {
                OpenConnResult.TransientError
            } else {
                OpenConnResult.Blocked
            }
        }
        return OpenConnResult.TransientError
    }

    private fun fetchTextStrict(serverBaseUrl: String, url: String): FetchResult {
        return when (val opened = openStrictConnection(serverBaseUrl, url, NETWORK_TIMEOUT_MS)) {
            is OpenConnResult.Ok -> {
                val conn = opened.conn
                try {
                    val body = conn.inputStream.bufferedReader(Charsets.UTF_8).use { reader ->
                        val buf = CharArray(8192)
                        val sb = StringBuilder()
                        var total = 0
                        while (total < 65536) {
                            val n = reader.read(buf, 0, minOf(buf.size, 65536 - total))
                            if (n <= 0) break
                            sb.append(buf, 0, n)
                            total += n
                        }
                        sb.toString()
                    }
                    FetchResult.Ok(body)
                } catch (_: Exception) {
                    FetchResult.TransientError
                } finally {
                    conn.disconnect()
                }
            }
            OpenConnResult.NotFound -> FetchResult.NotFound
            OpenConnResult.TransientError -> FetchResult.TransientError
            OpenConnResult.Blocked -> FetchResult.TransientError
        }
    }

    private fun downloadFileStrict(serverBaseUrl: String, url: String, dest: File, expectedSize: Long): DownloadStatus {
        return when (val opened = openStrictConnection(serverBaseUrl, url, DOWNLOAD_READ_TIMEOUT_MS)) {
            is OpenConnResult.Ok -> {
                val conn = opened.conn
                try {
                    var total = 0L
                    conn.inputStream.use { input ->
                        FileOutputStream(dest).use { out ->
                            val buf = ByteArray(16 * 1024)
                            while (true) {
                                val n = input.read(buf)
                                if (n <= 0) break
                                total += n
                                if (total > expectedSize) return DownloadStatus.FAILED
                                out.write(buf, 0, n)
                            }
                        }
                    }
                    if (total == expectedSize) DownloadStatus.OK else DownloadStatus.TRANSIENT_ERROR
                } catch (_: Exception) {
                    DownloadStatus.TRANSIENT_ERROR
                } finally {
                    conn.disconnect()
                }
            }
            OpenConnResult.TransientError -> DownloadStatus.TRANSIENT_ERROR
            OpenConnResult.NotFound, OpenConnResult.Blocked -> DownloadStatus.FAILED
        }
    }
}
