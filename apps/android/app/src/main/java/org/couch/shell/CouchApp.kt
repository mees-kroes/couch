package org.couch.shell

import android.app.Application

/**
 * Installs crash recording at process start so uncaught exceptions and Android 11+ ANRs
 * are captured even before MainActivity runs.
 */
class CouchApp : Application() {
    override fun onCreate() {
        super.onCreate()
        CrashStore.installExceptionHandler(this)
        CrashStore.checkHistoricalAnr(this)
    }
}
