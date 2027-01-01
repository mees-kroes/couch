package org.couch.shell

import android.app.NotificationManager
import android.app.Service
import android.app.UiModeManager
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Android 7-13 (API 24-33) foreground `dataSync` service for kept films and episodes.
 * Continues running when Couch is closed or swiped away, and stops itself (removing its
 * notification) as soon as no transfer can run right now.
 */
class KeepTransferService : Service() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val gate = ServiceHostGate()
    private var activeHost: ServiceHost? = null

    private inner class ServiceHost(
        private val hostId: Long,
    ) : KeepTransferHost {
        val stopped = AtomicBoolean(false)

        override fun updateNotification(summary: KeepTransferSummary) {
            if (stopped.get()) return
            try {
                val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                nm?.notify(KeepNotification.NOTIFICATION_ID, KeepNotification.build(this@KeepTransferService, summary))
            } catch (_: Exception) { /* ignore */ }
        }

        override fun finishHost(reschedule: Boolean) {
            if (!stopped.compareAndSet(false, true)) return
            val shouldPost = synchronized(gate) { gate.onHostFinished(hostId) }
            if (!shouldPost) return
            mainHandler.post {
                val stopStartId = synchronized(gate) {
                    if (activeHost !== this@ServiceHost) return@post
                    val sid = gate.onStopRunnable(hostId) ?: return@post
                    activeHost = null
                    sid
                }
                try {
                    ServiceCompat.stopForeground(this@KeepTransferService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                } catch (_: Exception) { /* ignore */ }
                KeepNotification.cancel(this@KeepTransferService)
                stopSelf(stopStartId)
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        if (uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION) {
            stopSelf(startId)
            return START_NOT_STICKY
        }

        val manager = KeepManager.get(applicationContext)
        val notif = KeepNotification.build(this, manager.currentSummaryFast())
        val fgsType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        } else {
            0
        }
        try {
            ServiceCompat.startForeground(this, KeepNotification.NOTIFICATION_ID, notif, fgsType)
        } catch (_: Exception) {
            stopSelf(startId)
            return START_NOT_STICKY
        }

        val newHost = synchronized(gate) {
            when (val action = gate.onStartCommand(startId)) {
                is ServiceStartAction.AttachNew -> {
                    ServiceHost(action.hostId).also { activeHost = it }
                }
                ServiceStartAction.WakeExisting -> null
            }
        }
        if (newHost != null) {
            manager.attachTransferHost(newHost)
        } else {
            manager.wakeTransferRunner()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        val hostToDetach = synchronized(gate) {
            val host = activeHost
            activeHost = null
            val activeId = gate.onDestroy()
            if (host != null && activeId != null && !host.stopped.getAndSet(true)) host else null
        }
        if (hostToDetach != null) {
            KeepManager.get(applicationContext).detachTransferHost(hostToDetach, systemStopped = true)
        }
        KeepNotification.cancel(this)
        super.onDestroy()
    }

    companion object {
        fun start(context: Context): Boolean {
            val appCtx = context.applicationContext
            return try {
                ContextCompat.startForegroundService(appCtx, Intent(appCtx, KeepTransferService::class.java))
                true
            } catch (_: Exception) {
                false
            }
        }

        fun stop(context: Context) {
            try {
                context.applicationContext.stopService(Intent(context.applicationContext, KeepTransferService::class.java))
            } catch (_: Exception) { /* ignore */ }
        }
    }
}
