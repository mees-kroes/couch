package org.couch.shell

import android.app.job.JobParameters
import android.app.job.JobService

/**
 * Scheduled on phones/tablets with a 30-minute minimum delay when Couch goes to the background
 * with nothing loaded in the player and no PiP window open. Cancelled immediately on return;
 * re-checks every guard right before committing a quiet Android 12+ update.
 */
class QuietUpdateJobService : JobService() {

    override fun onStartJob(params: JobParameters): Boolean {
        return AppUpdater.runScheduledPhoneQuietInstall(applicationContext) {
            jobFinished(params, false)
        }
    }

    override fun onStopJob(params: JobParameters): Boolean = false
}
