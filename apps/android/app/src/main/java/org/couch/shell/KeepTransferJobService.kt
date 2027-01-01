package org.couch.shell

import android.app.UiModeManager
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.content.res.Configuration
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.PersistableBundle
import androidx.annotation.RequiresApi
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Android 14+ (API 34+) user-initiated data transfer JobService for kept films and episodes.
 *
 * Uses `setUserInitiated(true)` with `setRequiredNetwork` (unmetered Wi-Fi unless `keepNow`
 * allowed mobile data) and attaches the single ongoing progress notification with
 * `JOB_END_NOTIFICATION_POLICY_REMOVE` so no notification lingers once transfers stop.
 */
@RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
class KeepTransferJobService : JobService() {

    private var activeHost: JobHost? = null

    private inner class JobHost(
        private val params: JobParameters,
        override val requiresUnmetered: Boolean,
    ) : KeepTransferHost {
        val stopped = AtomicBoolean(false)

        override fun updateNotification(summary: KeepTransferSummary) {
            if (stopped.get()) return
            try {
                val notif = KeepNotification.build(this@KeepTransferJobService, summary)
                setNotification(
                    params,
                    KeepNotification.NOTIFICATION_ID,
                    notif,
                    JOB_END_NOTIFICATION_POLICY_REMOVE,
                )
            } catch (_: Exception) {
                // Ignore if job ended concurrently.
            }
        }

        override fun finishHost(reschedule: Boolean) {
            if (!stopped.compareAndSet(false, true)) return
            try {
                jobFinished(params, reschedule)
            } catch (_: Exception) { /* ignore */ }
        }
    }

    override fun onStartJob(params: JobParameters): Boolean {
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        if (uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION) {
            return false
        }

        val manager = KeepManager.get(applicationContext)
        val initialNotif = KeepNotification.build(this, manager.currentSummaryFast())
        try {
            setNotification(
                params,
                KeepNotification.NOTIFICATION_ID,
                initialNotif,
                JOB_END_NOTIFICATION_POLICY_REMOVE,
            )
        } catch (_: Exception) {
            return false
        }

        val reqUnmetered = if (params.extras.containsKey(EXTRA_REQUIRE_UNMETERED)) {
            params.extras.getInt(EXTRA_REQUIRE_UNMETERED, 1) != 0
        } else {
            true
        }
        val host = JobHost(params, reqUnmetered)
        activeHost = host
        manager.attachTransferHost(host)
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        val host = activeHost
        activeHost = null
        if (host != null) {
            host.stopped.set(true)
            return KeepManager.get(applicationContext).detachTransferHost(host, systemStopped = true)
        }
        return false
    }

    companion object {
        const val JOB_ID = 1502
        private const val EXTRA_REQUIRE_UNMETERED = "require_unmetered"

        fun pendingJobState(context: Context): PendingTransferJob {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                return PendingTransferJob.NONE
            }
            val scheduler = context.applicationContext
                .getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler
                ?: return PendingTransferJob.NONE
            val info = try {
                scheduler.getPendingJob(JOB_ID)
            } catch (_: Exception) {
                null
            } ?: return PendingTransferJob.NONE
            val reqUnmetered = if (info.extras.containsKey(EXTRA_REQUIRE_UNMETERED)) {
                info.extras.getInt(EXTRA_REQUIRE_UNMETERED, 1) != 0
            } else {
                info.requiredNetwork?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) == true
            }
            return PendingTransferJob(
                exists = true,
                requireUnmetered = reqUnmetered,
                userInitiated = info.isUserInitiated,
            )
        }

        fun schedule(
            context: Context,
            requireUnmetered: Boolean,
            estimatedDownloadBytes: Long,
            userInitiated: Boolean,
        ): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return false
            val appCtx = context.applicationContext
            val scheduler = appCtx.getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler
                ?: return false

            val netBuilder = NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            if (requireUnmetered) {
                netBuilder.addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
            }
            val networkRequest = netBuilder.build()
            val estBytes = estimatedDownloadBytes.coerceAtLeast(1024L)
            val extras = PersistableBundle().apply {
                putInt(EXTRA_REQUIRE_UNMETERED, if (requireUnmetered) 1 else 0)
            }

            fun buildJob(asUdt: Boolean): JobInfo {
                val builder = JobInfo.Builder(
                    JOB_ID,
                    ComponentName(appCtx, KeepTransferJobService::class.java),
                )
                    .setRequiredNetwork(networkRequest)
                    .setEstimatedNetworkBytes(estBytes, 0L)
                    .setExtras(extras)
                if (asUdt) {
                    builder.setUserInitiated(true)
                }
                return builder.build()
            }

            if (userInitiated) {
                val udtResult = try {
                    scheduler.schedule(buildJob(asUdt = true))
                } catch (_: Exception) {
                    JobScheduler.RESULT_FAILURE
                }
                if (udtResult == JobScheduler.RESULT_SUCCESS) return true
            }

            // Never replace an existing pending UDT job of the same need with a regular background job.
            if (!KeepPlan.shouldFallbackToNonUdtSchedule(requireUnmetered, pendingJobState(appCtx))) {
                return true
            }

            return try {
                scheduler.schedule(buildJob(asUdt = false)) == JobScheduler.RESULT_SUCCESS
            } catch (_: Exception) {
                false
            }
        }

        fun cancel(context: Context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return
            try {
                val scheduler = context.applicationContext
                    .getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler
                scheduler?.cancel(JOB_ID)
            } catch (_: Exception) { /* ignore */ }
        }
    }
}
