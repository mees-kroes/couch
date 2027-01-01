package org.couch.shell

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build

data class KeepTransferSummary(
    val title: String,
    val extraCount: Int,
    val totalBytes: Long,
    val gotBytes: Long,
)

/**
 * Single ongoing progress notification for all active kept-film downloads (name, progress, Stop button).
 * Never includes any URL or address. Removed immediately once nothing is coming in.
 */
object KeepNotification {

    const val CHANNEL_ID = "keep"
    const val NOTIFICATION_ID = 42
    private const val REQ_OPEN = 142
    private const val REQ_STOP = 143

    fun actionStopAll(context: Context): String = "${context.packageName}.action.KEEP_STOP_ALL"

    fun ensureChannel(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            context.getString(R.string.keep_channel),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            setShowBadge(false)
        }
        nm.createNotificationChannel(channel)
    }

    @Suppress("DEPRECATION")
    fun build(context: Context, summary: KeepTransferSummary?): Notification {
        ensureChannel(context)
        val openIntent = Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val openPi = PendingIntent.getActivity(
            context,
            REQ_OPEN,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val stopIntent = Intent(context, KeepActionReceiver::class.java).apply {
            action = actionStopAll(context)
        }
        val stopPi = PendingIntent.getBroadcast(
            context,
            REQ_STOP,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val baseTitle = summary?.title?.trim().orEmpty().ifEmpty { context.getString(R.string.app_name) }
        val title = if (summary != null && summary.extraCount > 0) {
            context.getString(R.string.keep_notif_more, baseTitle, summary.extraCount)
        } else {
            baseTitle
        }

        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(context, CHANNEL_ID)
        } else {
            Notification.Builder(context).setPriority(Notification.PRIORITY_LOW)
        }

        if (summary != null && summary.totalBytes > 0L) {
            val clampedGot = summary.gotBytes.coerceIn(0L, summary.totalBytes)
            val permille = ((clampedGot * 1000L) / summary.totalBytes).toInt().coerceIn(0, 1000)
            val percent = (permille / 10).coerceIn(0, 100)
            builder
                .setContentText("$percent%")
                .setProgress(1000, permille, false)
        } else {
            builder
                .setContentText(context.getString(R.string.keep_notif_coming))
                .setProgress(0, 0, true)
        }

        builder
            .setSmallIcon(R.drawable.ic_card)
            .setContentTitle(title)
            .setContentIntent(openPi)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_PROGRESS)
            .addAction(
                Notification.Action.Builder(
                    null,
                    context.getString(R.string.keep_stop),
                    stopPi,
                ).build(),
            )

        return builder.build()
    }

    fun cancel(context: Context) {
        try {
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.cancel(NOTIFICATION_ID)
        } catch (_: Exception) { /* ignore */ }
    }
}

/** Handles the Stop button on the download notification. */
class KeepActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action != KeepNotification.actionStopAll(context)) return
        val pending = goAsync()
        val appCtx = context.applicationContext
        Thread {
            try {
                KeepManager.get(appCtx).stopAllActive()
            } finally {
                pending.finish()
            }
        }.start()
    }
}
