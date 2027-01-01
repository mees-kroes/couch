package org.couch.shell

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.util.Locale

/**
 * Main-thread Android SpeechRecognizer controller backed by [VoiceSessionGate].
 *
 * Guarantees:
 * - Only touches SpeechRecognizer on the main thread.
 * - One recogniser at a time; destroyed as soon as a listen ends, the page leaves, or the app pauses.
 * - Exactly one terminal event per listen (final heard or off); 12-second watchdog ends hung listens.
 * - Never writes recognised words to logs, crash files, or SharedPreferences.
 */
class VoiceController(
    private val activity: AppCompatActivity,
    private val requestMicPermission: () -> Unit,
    private val dispatchVoice: (JSONObject) -> Unit,
) {
    private companion object {
        const val PREFS_NAME = "couch_shell"
        const val KEY_MIC_ASKED = "mic_permission_asked"
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val gate = VoiceSessionGate()

    private var recognizer: SpeechRecognizer? = null
    private var timeoutRunnable: Runnable? = null
    private var awaitingPermissionSessionId: Int = 0
    private var awaitingPermissionLanguageTag: String? = null

    @Volatile
    private var permanentlyRefused: Boolean = false

    fun refreshPermissionState() {
        val granted = isMicGranted()
        val askedBefore = readAskedBefore()
        val rationale = if (granted || !askedBefore) {
            false
        } else {
            try {
                ActivityCompat.shouldShowRequestPermissionRationale(activity, Manifest.permission.RECORD_AUDIO)
            } catch (_: Exception) {
                false
            }
        }
        permanentlyRefused = VoiceLogic.isPermanentlyRefused(granted, askedBefore, rationale)
    }

    fun canListen(): Boolean {
        val available = try {
            SpeechRecognizer.isRecognitionAvailable(activity)
        } catch (_: Exception) {
            false
        }
        val granted = isMicGranted()
        if (granted) {
            permanentlyRefused = false
            return available
        }
        return available && !permanentlyRefused
    }

    fun listen(language: String?) {
        mainHandler.post {
            if (activity.isFinishing || activity.isDestroyed) return@post
            listenOnMain(language)
        }
    }

    fun stopListening() {
        mainHandler.post {
            stopInternal(notifyPage = true)
        }
    }

    /** Called synchronously on main thread from MainActivity.onPause(). */
    fun onHostPause() {
        // When Android's own RECORD_AUDIO dialog takes foreground focus, no recogniser exists yet;
        // keep the pending permission session alive until the user answers the dialog.
        if (awaitingPermissionSessionId != 0 && recognizer == null) return
        stopInternal(notifyPage = true)
    }

    /** Called synchronously on main thread from MainActivity.onStop(). */
    fun onHostStop() {
        if (awaitingPermissionSessionId != 0 && recognizer == null) return
        stopInternal(notifyPage = true)
    }

    /** Called on main thread when the page reloads, navigates away, crashes, shows setup, or activity destroys. */
    fun onPageLeave() {
        awaitingPermissionSessionId = 0
        awaitingPermissionLanguageTag = null
        cancelTimeout()
        destroyRecognizer()
        gate.cancelSilently()
    }

    /** Called on main thread from ActivityResultContracts.RequestPermission callback. */
    fun onPermissionResult(granted: Boolean) {
        refreshPermissionState()
        val sessionId = awaitingPermissionSessionId
        val tag = awaitingPermissionLanguageTag
        awaitingPermissionSessionId = 0
        awaitingPermissionLanguageTag = null
        if (sessionId == 0) return

        val refused = gate.onPermissionResult(sessionId, granted)
        if (refused != null) {
            emit(refused)
            return
        }
        if (granted && tag != null && !activity.isFinishing && !activity.isDestroyed) {
            startRecognizer(sessionId, tag)
        }
    }

    private fun listenOnMain(language: String?) {
        cancelTimeout()
        destroyRecognizer()
        awaitingPermissionSessionId = 0
        awaitingPermissionLanguageTag = null

        val started = gate.start()
        started.previousEnded?.let { emit(it) }
        val sessionId = started.sessionId

        val available = try {
            SpeechRecognizer.isRecognitionAvailable(activity)
        } catch (_: Exception) {
            false
        }
        if (!available) {
            gate.onError(sessionId, -1)?.let { emit(it) }
            return
        }

        refreshPermissionState()
        val languageTag = VoiceLogic.toLanguageTag(language, Locale.getDefault().toLanguageTag())

        if (!isMicGranted()) {
            if (permanentlyRefused) {
                gate.onPermissionResult(sessionId, false)?.let { emit(it) }
                return
            }
            markAskedBefore()
            awaitingPermissionSessionId = sessionId
            awaitingPermissionLanguageTag = languageTag
            try {
                requestMicPermission()
            } catch (_: Exception) {
                awaitingPermissionSessionId = 0
                awaitingPermissionLanguageTag = null
                gate.onError(sessionId, -1)?.let { emit(it) }
            }
            return
        }

        startRecognizer(sessionId, languageTag)
    }

    private fun startRecognizer(sessionId: Int, languageTag: String) {
        if (!gate.isActive(sessionId)) return
        destroyRecognizer()

        val sr = try {
            SpeechRecognizer.createSpeechRecognizer(activity)
        } catch (_: Exception) {
            null
        }
        if (sr == null) {
            gate.onError(sessionId, -1)?.let { emit(it) }
            return
        }

        recognizer = sr
        sr.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) {
                gate.onReady(sessionId)?.let { emit(it) }
            }

            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(rmsdB: Float) {}
            override fun onBufferReceived(buffer: ByteArray?) {}
            override fun onEndOfSpeech() {}

            override fun onError(error: Int) {
                if (gate.isActive(sessionId)) {
                    cancelTimeout()
                    destroyRecognizer()
                }
                gate.onError(sessionId, error)?.let { emit(it) }
            }

            override fun onResults(results: Bundle?) {
                if (gate.isActive(sessionId)) {
                    cancelTimeout()
                    destroyRecognizer()
                }
                val text = extractText(results)
                gate.onResults(sessionId, text)?.let { emit(it) }
            }

            override fun onPartialResults(partialResults: Bundle?) {
                val text = extractText(partialResults)
                gate.onPartial(sessionId, text)?.let { ev ->
                    armTimeout(sessionId)
                    emit(ev)
                }
            }

            override fun onEvent(eventType: Int, params: Bundle?) {}
        })

        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_WEB_SEARCH)
            putExtra(RecognizerIntent.EXTRA_LANGUAGE, languageTag)
            putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1)
            putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, activity.packageName)
        }

        armTimeout(sessionId)
        try {
            sr.startListening(intent)
        } catch (_: Exception) {
            cancelTimeout()
            destroyRecognizer()
            gate.onError(sessionId, -1)?.let { emit(it) }
        }
    }

    private fun extractText(bundle: Bundle?): String? {
        if (bundle == null) return null
        val list = bundle.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
        val primary = list?.firstOrNull()?.trim()
        if (!primary.isNullOrEmpty()) return primary
        val unstable = bundle.getStringArrayList("android.speech.extra.UNSTABLE_TEXT")
        return unstable?.firstOrNull()?.trim()?.ifEmpty { null }
    }

    private fun armTimeout(sessionId: Int) {
        cancelTimeout()
        val task = Runnable {
            if (gate.isActive(sessionId)) {
                destroyRecognizer()
                gate.onTimeout(sessionId)?.let { emit(it) }
            }
        }
        timeoutRunnable = task
        mainHandler.postDelayed(task, VoiceLogic.TIMEOUT_MS)
    }

    private fun cancelTimeout() {
        timeoutRunnable?.let { mainHandler.removeCallbacks(it) }
        timeoutRunnable = null
    }

    private fun destroyRecognizer() {
        val sr = recognizer ?: return
        recognizer = null
        try {
            sr.cancel()
        } catch (_: Exception) { /* ignore */ }
        try {
            sr.destroy()
        } catch (_: Exception) { /* ignore */ }
    }

    private fun stopInternal(notifyPage: Boolean) {
        awaitingPermissionSessionId = 0
        awaitingPermissionLanguageTag = null
        cancelTimeout()
        destroyRecognizer()
        val ended = gate.stop()
        if (notifyPage && ended != null) {
            emit(ended)
        }
    }

    private fun emit(event: VoiceEvent) {
        val payload = JSONObject().put("state", event.state)
        when (event.state) {
            "heard" -> {
                payload.put("text", event.text.orEmpty())
                payload.put("final", event.isFinal)
            }
            "off" -> {
                payload.put("why", event.why ?: "failed")
            }
        }
        dispatchVoice(payload)
    }

    private fun isMicGranted(): Boolean =
        ContextCompat.checkSelfPermission(activity, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED

    private fun readAskedBefore(): Boolean =
        activity.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getBoolean(KEY_MIC_ASKED, false)

    private fun markAskedBefore() {
        activity.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_MIC_ASKED, true)
            .apply()
    }
}
