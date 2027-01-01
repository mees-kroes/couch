package org.couch.shell

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import androidx.core.content.pm.PackageInfoCompat
import org.json.JSONObject
import java.io.File
import java.io.PrintWriter
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/**
 * Records uncaught exceptions, Android 11+ ANRs (ApplicationExitInfo), and dead
 * WebView renderers into a small private file and hands the last crash to JS once
 * on the next start via CouchAndroid.lastCrash() (emptied immediately after reading).
 */
object CrashStore {

    private const val CRASH_FILE_NAME = "last_crash.json"
    private const val PREFS_NAME = "couch_shell_crash"
    private const val KEY_LAST_ANR_TS = "last_anr_ts"
    private const val MAX_STACK_CHARS = 3000
    private const val MAX_MESSAGE_CHARS = 500

    private val lock = Any()
    @Volatile
    private var handlerInstalled = false

    fun installExceptionHandler(context: Context) {
        if (handlerInstalled) return
        synchronized(lock) {
            if (handlerInstalled) return
            handlerInstalled = true
            val appCtx = context.applicationContext
            val previous = Thread.getDefaultUncaughtExceptionHandler()
            Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
                try {
                    val sw = StringWriter()
                    throwable.printStackTrace(PrintWriter(sw))
                    val msg = throwable.message ?: throwable.javaClass.simpleName
                    record(
                        context = appCtx,
                        kind = "exception",
                        message = "Thread ${thread.name}: $msg",
                        stack = sw.toString(),
                    )
                } catch (_: Throwable) {
                    // Never mask the original crash.
                } finally {
                    previous?.uncaughtException(thread, throwable)
                }
            }
        }
    }

    fun checkHistoricalAnr(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        val appCtx = context.applicationContext
        try {
            val am = appCtx.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return
            val reasons = am.getHistoricalProcessExitReasons(appCtx.packageName, 0, 5)
            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val lastSeen = prefs.getLong(KEY_LAST_ANR_TS, 0L)
            val latestAnr = reasons
                .filter { it.reason == ApplicationExitInfo.REASON_ANR && it.timestamp > lastSeen }
                .maxByOrNull { it.timestamp }
                ?: return

            prefs.edit().putLong(KEY_LAST_ANR_TS, latestAnr.timestamp).apply()
            val trace = readTraceCapped(latestAnr)
            record(
                context = appCtx,
                kind = "anr",
                message = latestAnr.description?.takeIf { it.isNotBlank() } ?: "Application Not Responding",
                stack = trace,
                timestampMs = latestAnr.timestamp,
            )
        } catch (_: Throwable) {
            // Ignore on restricted devices/ROMs.
        }
    }

    private fun readTraceCapped(info: ApplicationExitInfo): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return ""
        return try {
            info.traceInputStream?.bufferedReader(Charsets.UTF_8)?.use { reader ->
                val buf = CharArray(MAX_STACK_CHARS)
                val sb = StringBuilder(MAX_STACK_CHARS)
                var remaining = MAX_STACK_CHARS
                while (remaining > 0) {
                    val n = reader.read(buf, 0, remaining)
                    if (n <= 0) break
                    sb.append(buf, 0, n)
                    remaining -= n
                }
                sb.toString()
            } ?: ""
        } catch (_: Throwable) {
            ""
        }
    }

    fun recordRendererGone(context: Context, didCrash: Boolean, urlHint: String?) {
        val safePlace = urlHint
            ?.substringBefore('?')
            ?.take(200)
            .orEmpty()
        val msg = if (didCrash) "WebView renderer crashed" else "WebView renderer killed by system"
        val stack = if (safePlace.isNotEmpty()) "renderer_gone didCrash=$didCrash page=$safePlace" else "renderer_gone didCrash=$didCrash"
        record(context.applicationContext, kind = "renderer", message = msg, stack = stack)
    }

    fun record(
        context: Context,
        kind: String,
        message: String,
        stack: String,
        timestampMs: Long = System.currentTimeMillis(),
    ) {
        val appCtx = context.applicationContext
        val payload = JSONObject()
            .put("time", formatUtc(timestampMs))
            .put("kind", kind)
            .put("message", message.trim().take(MAX_MESSAGE_CHARS))
            .put("stack", stack.take(MAX_STACK_CHARS))
            .put("version", appVersionLabel(appCtx))
            .toString()

        synchronized(lock) {
            try {
                val target = File(appCtx.filesDir, CRASH_FILE_NAME)
                val tmp = File(appCtx.filesDir, "$CRASH_FILE_NAME.tmp")
                tmp.writeText(payload, Charsets.UTF_8)
                if (!tmp.renameTo(target)) {
                    target.writeText(payload, Charsets.UTF_8)
                    tmp.delete()
                }
            } catch (_: Throwable) {
                // Best effort only.
            }
        }
    }

    fun readAndClear(context: Context): String {
        val appCtx = context.applicationContext
        synchronized(lock) {
            val target = File(appCtx.filesDir, CRASH_FILE_NAME)
            if (!target.isFile) return ""
            return try {
                val content = target.readText(Charsets.UTF_8)
                target.delete()
                content
            } catch (_: Throwable) {
                target.delete()
                ""
            }
        }
    }

    fun appVersionLabel(context: Context): String {
        return try {
            val info = context.packageManager.getPackageInfo(context.packageName, 0)
            val name = info.versionName ?: "0"
            val code = PackageInfoCompat.getLongVersionCode(info)
            "$name ($code)"
        } catch (_: Throwable) {
            "unknown"
        }
    }

    private fun formatUtc(ms: Long): String {
        val fmt = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US)
        fmt.timeZone = TimeZone.getTimeZone("UTC")
        return fmt.format(Date(ms))
    }
}
