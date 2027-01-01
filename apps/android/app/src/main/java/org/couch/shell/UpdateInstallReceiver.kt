package org.couch.shell

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build

/**
 * Receives PackageInstaller commit results for self-updates:
 * - On Android 12+ quiet install, if Android answers STATUS_PENDING_USER_ACTION anyway,
 *   abandons the session cleanly (no leaked sessions) and records that this version needs
 *   the system's own prompt on the next foreground open (quiet install will be tried again
 *   for the next version).
 * - On prompted install, launches the system confirmation intent (never during playback)
 *   and respects "no" / cancellation for 7 days, for that one version.
 * - Cleans up staged APKs quietly on success or unrecoverable failure.
 */
class UpdateInstallReceiver : BroadcastReceiver() {

    companion object {
        const val EXTRA_SILENT_MODE = "silent_mode"
        const val EXTRA_SESSION_ID = "couch_session_id"
        const val EXTRA_VERSION_CODE = "couch_version_code"

        fun actionInstallResult(context: Context): String =
            "${context.packageName}.action.UPDATE_INSTALL_RESULT"
    }

    @Suppress("DEPRECATION")
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != actionInstallResult(context)) return
        val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
        val silentMode = intent.getBooleanExtra(EXTRA_SILENT_MODE, false)
        val sessionId = intent.getIntExtra(
            PackageInstaller.EXTRA_SESSION_ID,
            intent.getIntExtra(EXTRA_SESSION_ID, -1),
        )
        val versionCode = intent.getLongExtra(EXTRA_VERSION_CODE, -1L)

        when (status) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                if (silentMode) {
                    // Abandon the quiet session so sessions never pile up, and fall back to
                    // the system's own prompt on next foreground open for this version only.
                    if (sessionId > 0) {
                        try {
                            context.packageManager.packageInstaller.abandonSession(sessionId)
                        } catch (_: Exception) { /* ignore */ }
                    }
                    if (versionCode > 0L) {
                        AppUpdater.recordQuietBlockedForVersion(context, versionCode)
                    }
                    return
                }
                val confirmIntent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                } else {
                    intent.getParcelableExtra(Intent.EXTRA_INTENT)
                }
                if (confirmIntent != null) {
                    AppUpdater.recordUserInstallPromptShown(context, versionCode)
                    confirmIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    try {
                        context.startActivity(confirmIntent)
                    } catch (_: Exception) {
                        if (sessionId > 0) {
                            try {
                                context.packageManager.packageInstaller.abandonSession(sessionId)
                            } catch (_: Exception) { /* ignore */ }
                        }
                    }
                }
            }
            PackageInstaller.STATUS_SUCCESS -> {
                AppUpdater.clearPendingArtifacts(context)
            }
            PackageInstaller.STATUS_FAILURE_ABORTED -> {
                // Only a "no" from a person counts. Giving up our own quiet attempt above reports the same status.
                if (!silentMode) AppUpdater.recordDeclinedForWeek(context, versionCode)
            }
            else -> {
                // Failure of any kind: clean up quietly and try again later.
                if (sessionId > 0) {
                    try {
                        context.packageManager.packageInstaller.abandonSession(sessionId)
                    } catch (_: Exception) { /* ignore */ }
                }
                AppUpdater.clearPendingArtifacts(context)
            }
        }
    }
}
