package org.couch.shell

import android.Manifest
import android.annotation.SuppressLint
import android.app.AppOpsManager
import android.app.DownloadManager
import android.app.PendingIntent
import android.app.PictureInPictureParams
import android.app.PictureInPictureUiState
import android.app.RemoteAction
import android.app.UiModeManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Rect
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.provider.Settings
import android.util.Rational
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.RequiresApi
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.media3.ui.PlayerView
import androidx.webkit.ScriptHandler
import androidx.webkit.WebViewCompat as AndroidXWebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLDecoder
import java.util.Locale
import java.util.concurrent.atomic.AtomicInteger

/**
 * Thin Android Phone & Android TV wrapper for Couch.
 *
 * - Without COUCH_DEFAULT_SERVER: asks once for the Couch server address and remembers it.
 * - With COUCH_DEFAULT_SERVER: opens that server straight away and saves it once it answers.
 * - Uses `/t56/` automatically on WebViews older than WebViewCompat.MIN_MODERN_CHROMIUM_MAJOR
 *   when `/t56/` answers (probed once per launch), otherwise `/`.
 * - Renders films through Media3 ExoPlayer (hardware video decoders only) behind a transparent WebView.
 * - Recovers automatically from a dead WebView renderer without closing the app.
 * - Self-updates from `<server>/app/android.json` with size, SHA-256, and signing-cert checks.
 * - On phones/tablets (never on TV), hands https:// film downloads to Android DownloadManager.
 */
class MainActivity : AppCompatActivity() {

    private companion object {
        const val PREFS_NAME = "couch_shell"
        const val KEY_SERVER_URL = "server_url"
        const val KEY_NOTIF_PERM_ASKED = "keep_notif_perm_asked"
        const val PROBE_TIMEOUT_MS = 4500
        const val DOWNLOAD_HEAD_TIMEOUT_MS = 4000
        const val MAX_FILENAME_BASE = 140
        val SAFE_VIDEO_EXTENSIONS = setOf("mkv", "mp4", "webm", "ts", "m4v", "mov", "avi")
        const val LOOK_AGAIN_MS = 5000L

        /** How often, and how long after each other, a page that wants to type is asked whether its field is there. */
        const val KEYBOARD_TRIES = 12
        const val KEYBOARD_TRY_MS = 50L
        const val EXTRA_BUTTON = "button"
        const val REQ_BUTTON = 101
        const val REQ_OPEN = 100
        const val CARD_PICTURE_TIMEOUT_MS = 6000
        const val CARD_PICTURE_MAX_BYTES = 4 * 1024 * 1024
        const val CARD_PICTURE_WIDTH = 640

        /** How long a phone stays on while a film is being looked for or stands paused. */
        const val AWAKE_WHILE_MS = 5L * 60L * 1000L
        fun actionButton(context: Context): String = "${context.packageName}.action.FILM_BUTTON"
    }

    private lateinit var rootContainer: FrameLayout
    private lateinit var playerView: PlayerView
    private lateinit var webView: WebView
    private lateinit var setupOverlay: View
    private lateinit var offlineOverlay: View
    private lateinit var updatePermOverlay: View
    private lateinit var serverInput: EditText
    private lateinit var setupError: TextView
    private lateinit var btnConnect: Button
    private lateinit var btnCancel: Button
    private lateinit var btnRetry: Button
    private lateinit var btnChange: Button
    private lateinit var btnUpdateAllow: Button
    private lateinit var btnUpdateLater: Button

    private lateinit var bridge: CouchPlayerBridge
    private lateinit var doorGate: CouchDoorGate
    private lateinit var door: CouchDoor
    private var doorScriptHandler: ScriptHandler? = null
    private var doorScriptOrigin: String? = null
    private lateinit var voiceController: VoiceController
    private lateinit var appUpdater: AppUpdater
    private lateinit var legacyChooser: LegacyRouteChooser
    private var mediaCard: MediaCard? = null
    private var keepManager: KeepManager? = null
    private var offlinePageManager: OfflinePageManager? = null
    private var keepListenersAttached: Boolean = false
    private var phoneKeepStartedAfterPage: Boolean = false
    private var offlineSyncTriggeredThisStart: Boolean = false

    private var isTv: Boolean = false
    private var isKeyboardOpen: Boolean = false
    private var isTurned: Boolean = false
    private var awake: Awake = Awake.NO
    private var isActivityStarted: Boolean = false
    private var inPipMode: Boolean = false
    private var webViewPaused: Boolean = false
    private var buttonReceiverRegistered: Boolean = false
    private var screenOffReceiverRegistered: Boolean = false
    private val mainHandler = Handler(Looper.getMainLooper())
    private var webViewChromiumMajor: Int? = null
    @Volatile
    private var allowedOrigin: String? = null
    @Volatile
    private var activeServerBase: String? = null
    private var pendingUnsavedServer: String? = null
    private var lastAttemptRaw: String? = null
    private var lastLoadedUrl: String? = null
    private var mainFrameFailed: Boolean = false
    private var serverAnsweredThisLoad: Boolean = false
    private val probeSeq = AtomicInteger(0)

    private var askedStoragePermission: Boolean = false
    private var askedNotificationPermission: Boolean = false
    @Volatile
    private var pendingDownload: Pair<String, String>? = null

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { /* transfer runs either way */ }

    private val keptEventListener: (String) -> Unit = { json ->
        if (::bridge.isInitialized) {
            bridge.dispatchRawJson("kept", json)
        }
    }

    private val onlineEventListener: (NetworkSnapshot, NetworkSnapshot) -> Unit = { prev, next ->
        if (prev.online != next.online && ::bridge.isInitialized) {
            bridge.dispatchOnline(next.online)
        }
    }

    private val storagePermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            val pending = pendingDownload
            pendingDownload = null
            if (granted && pending != null) {
                enqueueDownloadAsync(pending.first, pending.second)
            }
        }

    private val micPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (::voiceController.isInitialized) {
                voiceController.onPermissionResult(granted)
            }
        }

    // Phone/tablet background timers (never scheduled on TV).
    private val delayedWebViewPause = Runnable {
        if (!isFinishing && !isDestroyed &&
            PhonePlaybackPolicy.shouldPauseWebViewAfterDelay(isTv, isActivityStarted, inPipMode)
        ) {
            webView.onPause()
            webViewPaused = true
        }
    }

    private val delayedDecoderRelease = Runnable {
        if (!isFinishing && !isDestroyed && ::bridge.isInitialized &&
            PhonePlaybackPolicy.shouldReleaseDecoderAfterDelay(
                isTv = isTv,
                isActivityStarted = isActivityStarted,
                inPipMode = inPipMode,
                hasLoadedMedia = bridge.hasActiveMedia(),
            )
        ) {
            bridge.releaseDecoderForBackground()
        }
    }

    /** As long as the screen says that Couch cannot be reached, the app looks by itself whether it is back. */
    private val lookAgain = Runnable { lookWhetherBack() }

    private val letPhoneRest = Runnable { if (!isDestroyed) rootContainer.keepScreenOn = false }

    /** The buttons of the small window, and those of the card in the top bar on Android 12 and older. */
    private val buttonReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (isTv || !isActivityStarted || !::bridge.isInitialized) return
            if (intent.action != actionButton(this@MainActivity)) return
            val name = intent.getStringExtra(EXTRA_BUTTON)
            FilmButton.entries.firstOrNull { it.name == name }?.let(bridge::press)
        }
    }

    private val screenOffReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (isTv || !::bridge.isInitialized) return
            if (intent.action == Intent.ACTION_SCREEN_ON) {
                // Off and on again so quickly that the small window never stopped: its buttons work again.
                if (isActivityStarted) bridge.onHostStarted()
                return
            }
            if (intent.action != Intent.ACTION_SCREEN_OFF) return
            bridge.tellDark(isHeld = rootContainer.keepScreenOn)
            val outcome = PhonePlaybackPolicy.decideLeave(
                isTv = false,
                sdkInt = Build.VERSION.SDK_INT,
                trigger = LeaveTrigger.SCREEN_LOCK,
                playback = bridge.currentPlaybackKind(),
                hasLoadedMedia = bridge.hasActiveMedia(),
                hasPipFeature = hasPipFeature(),
                pipAllowedBySettings = isPipAllowedBySettings(),
                hasVisibleOverlay = hasVisibleOverlay(),
                inPipMode = inPipMode,
                isFinishing = isFinishing || isDestroyed,
            )
            bridge.onHostStopped()
            if (outcome.action == BackgroundAction.PAUSE_AND_KEEP) {
                bridge.pauseForBackground()
                updatePipParams()
            }
        }
    }

    private val pipBoundsListener = View.OnLayoutChangeListener { _, l, t, r, b, ol, ot, or, ob ->
        if (l != ol || t != ot || r != or || b != ob) {
            updatePipParams()
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        isTv = detectTv()
        applySystemBars()

        rootContainer = findViewById(R.id.root_container)
        playerView = findViewById(R.id.player_view)
        webView = findViewById(R.id.web_view)
        setupOverlay = findViewById(R.id.setup_overlay)
        offlineOverlay = findViewById(R.id.offline_overlay)
        updatePermOverlay = findViewById(R.id.update_perm_overlay)
        serverInput = findViewById(R.id.server_input)
        setupError = findViewById(R.id.setup_error)
        btnConnect = findViewById(R.id.btn_connect)
        btnCancel = findViewById(R.id.btn_cancel)
        btnRetry = findViewById(R.id.btn_retry)
        btnChange = findViewById(R.id.btn_change)
        btnUpdateAllow = findViewById(R.id.btn_update_allow)
        btnUpdateLater = findViewById(R.id.btn_update_later)

        rootContainer.isFocusable = false
        playerView.isFocusable = false
        playerView.isFocusableInTouchMode = false
        playerView.descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS

        val onVideoVisible: (Boolean) -> Unit = { visible ->
            playerView.visibility = if (visible) View.VISIBLE else View.GONE
            if (isTv) rootContainer.keepScreenOn = visible else updateStayAwake()
            webView.setBackgroundColor(if (visible) Color.TRANSPARENT else Color.BLACK)
        }
        val onExit: () -> Unit = { finish() }
        val onOpenSettings: () -> Unit = { showSetup(allowCancel = !readSavedUrl().isNullOrBlank()) }

        appUpdater = AppUpdater(
            context = this,
            isTv = isTv,
            isPlaybackActive = { if (::bridge.isInitialized) bridge.isPlaybackActive() else false },
            hasLoadedMedia = { if (::bridge.isInitialized) bridge.hasActiveMedia() else false },
            isInPictureInPicture = { inPipMode },
            onNeedInstallPermission = { showUpdatePermissionOverlay() },
        )

        voiceController = VoiceController(
            activity = this,
            requestMicPermission = {
                if (!isFinishing && !isDestroyed) {
                    micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
                }
            },
            dispatchVoice = { payload ->
                if (::bridge.isInitialized) bridge.dispatchVoice(payload)
            },
        )
        voiceController.refreshPermissionState()

        // Keep, offline page, legacy downloads, and screen turning are phone/tablet only, never on Android TV.
        if (!isTv) {
            keepManager = KeepManager.get(applicationContext).also { km ->
                keepListenersAttached = true
                km.addKeptEventListener(keptEventListener)
                km.networkMonitor.addListener(onlineEventListener)
            }
            offlinePageManager = OfflinePageManager(applicationContext)
        }

        bridge = if (isTv) {
            CouchPlayerBridge(
                context = this,
                isTv = true,
                playerView = playerView,
                webView = webView,
                onVideoVisible = onVideoVisible,
                onExit = onExit,
                onOpenServerSettings = onOpenSettings,
                getUpdateWaiting = { appUpdater.waitingVersionName() },
                getUpdatesAllowed = { appUpdater.isUpdatesAllowed() },
                canListenVoice = { voiceController.canListen() },
                onListenVoice = { lang -> voiceController.listen(lang) },
                onStopListeningVoice = { voiceController.stopListening() },
                onLookForUpdate = { report -> appUpdater.lookNow(report) },
                onShowKeyboard = { showTvKeyboard() },
            )
        } else {
            val km = keepManager!!
            CouchPhonePlayerBridge(
                context = this,
                playerView = playerView,
                webView = webView,
                onVideoVisible = onVideoVisible,
                onExit = onExit,
                onOpenServerSettings = onOpenSettings,
                getUpdateWaiting = { appUpdater.waitingVersionName() },
                getUpdatesAllowed = { appUpdater.isUpdatesAllowed() },
                canListenVoice = { voiceController.canListen() },
                onListenVoice = { lang -> voiceController.listen(lang) },
                onStopListeningVoice = { voiceController.stopListening() },
                onLookForUpdate = { report -> appUpdater.lookNow(report) },
                onPlaybackMetaChanged = { onPhonePlaybackMetaChanged() },
                resolveKeptMedia = { key -> km.resolvePlayable(key) },
                verifyKeptStillPresent = { key -> km.verifyStillPresentOrPrune(key) },
                resolveKeptSubtitleUrl = { raw -> resolveKeptSubtitleUrl(raw) },
                onDownload = { address, name -> requestDownload(address, name) },
                onTurn = { on -> setPhoneTurn(on) },
                onKeep = { specJson ->
                    val accepted = km.keep(specJson, activeServerBase)
                    if (accepted) maybeRequestNotificationPermission()
                    accepted
                },
                onKeepStop = { key -> km.keepStop(key) },
                onKeepRemove = { key -> km.keepRemove(key) },
                onKeepNow = { key -> km.keepNow(key) },
                getKept = { km.keptJson() },
                getOnline = { km.networkMonitor.isOnlineNow() },
            )
        }

        if (isTv) watchTvKeyboard()
        if (!isTv) {
            mediaCard = makeMediaCard()
            registerPhoneReceivers()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                playerView.addOnLayoutChangeListener(pipBoundsListener)
                playerView.videoSurfaceView?.takeIf { it !== playerView }
                    ?.addOnLayoutChangeListener(pipBoundsListener)
            }
        }

        val supportsDocStartScript = try {
            WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)
        } catch (_: Throwable) {
            false
        }
        doorGate = CouchDoorGate(canUseWord = supportsDocStartScript)
        door = CouchDoor(bridge, doorGate)

        configureWebView()
        webViewChromiumMajor = detectWebViewChromiumMajor()
        legacyChooser = LegacyRouteChooser(webViewChromiumMajor) { probeUrl -> isT56Reachable(probeUrl) }

        wireButtons()
        wireBackNavigation()

        val startup = ShellConfig.resolveStartup(readSavedUrl(), BuildConfig.DEFAULT_SERVER)
        when (startup.mode) {
            StartupMode.OPEN_SAVED -> {
                val url = startup.serverUrl!!
                lastAttemptRaw = url
                openServer(url, saveOnAnswer = false)
            }
            StartupMode.OPEN_DEFAULT_UNSAVED -> {
                val url = startup.serverUrl!!
                lastAttemptRaw = url
                openServer(url, saveOnAnswer = true)
            }
            StartupMode.ASK_SETUP -> {
                showSetup(allowCancel = false)
            }
        }
    }

    override fun onStart() {
        super.onStart()
        isActivityStarted = true
        if (::bridge.isInitialized) bridge.onHostStarted()
        lookWhetherBack()
        if (!isTv) {
            cancelPhoneBackgroundTimers()
            appUpdater.onHostStart()
            keepManager?.setActivityForeground(true)
            if (phoneKeepStartedAfterPage) {
                keepManager?.onAppOpenedAsync(activeServerBase)
            }
        }
        webView.onResume()
        webViewPaused = false
        if (!isTv) {
            bridge.restoreDecoderOnForeground()
            updateMediaCard()
        }
        restoreSurfaceAfterBackground()
    }

    override fun onResume() {
        super.onResume()
        if (::bridge.isInitialized) bridge.onHostStarted()
        if (!isTv) {
            cancelPhoneBackgroundTimers()
            inPipMode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && isInPictureInPictureMode
            awake = Awake.NO // somebody is back: the few minutes begin again
            updateStayAwake()
        }
        webView.onResume()
        webViewPaused = false
        restoreSurfaceAfterBackground()
        voiceController.refreshPermissionState()
        if (!isTv && !inPipMode && isTurned) {
            applyPhoneTurnState()
        }
        appUpdater.onForeground()
        if (!isTv) {
            updatePipParams()
        }
        if (!inPipMode) {
            if (!hasVisibleOverlay()) {
                ensureWebViewFocus()
            } else {
                ensureOverlayFocus()
            }
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus) return
        if (!isTv && !inPipMode && isTurned) {
            applySystemBars()
        }
        if (!inPipMode) {
            if (!hasVisibleOverlay()) {
                ensureWebViewFocus()
            } else {
                ensureOverlayFocus()
            }
        }
    }

    override fun onPause() {
        super.onPause()
        voiceController.onHostPause()
        if (PhonePlaybackPolicy.shouldPauseOnHostPause(isTv)) {
            bridge.onHostPause()
        }
    }

    override fun onStop() {
        super.onStop()
        isActivityStarted = false
        mainHandler.removeCallbacks(lookAgain)
        voiceController.onHostStop()
        if (isTv) {
            // Stop playback and voice synchronously and tell the page BEFORE pausing WebView, so sleep/Home
            // never leaves audio or microphone running or a dead black surface when returning.
            bridge.stopForBackground()
            webView.onPause()
            webViewPaused = true
            appUpdater.onBackground()
            return
        }

        if (!inPipMode) {
            bridge.onHostStopped()
        }
        val outcome = PhonePlaybackPolicy.decideLeave(
            isTv = false,
            sdkInt = Build.VERSION.SDK_INT,
            trigger = LeaveTrigger.STOP_IN_BG,
            playback = bridge.currentPlaybackKind(),
            hasLoadedMedia = bridge.hasActiveMedia(),
            hasPipFeature = hasPipFeature(),
            pipAllowedBySettings = isPipAllowedBySettings(),
            hasVisibleOverlay = hasVisibleOverlay(),
            inPipMode = inPipMode,
            isFinishing = isFinishing || isDestroyed,
        )
        if (outcome.action == BackgroundAction.PAUSE_AND_KEEP) {
            bridge.pauseForBackground()
        }
        updateMediaCard()
        cancelPhoneBackgroundTimers()
        outcome.scheduleWebViewPauseMs?.let { delayMs ->
            mainHandler.postDelayed(delayedWebViewPause, delayMs)
        }
        outcome.scheduleDecoderReleaseMs?.let { delayMs ->
            mainHandler.postDelayed(delayedDecoderRelease, delayMs)
        }
        appUpdater.onBackground()
        keepManager?.setActivityForeground(false)
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (isTv || !::bridge.isInitialized || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        if (!inPipMode) {
            bridge.onHostBackground()
        }
        val outcome = PhonePlaybackPolicy.decideLeave(
            isTv = false,
            sdkInt = Build.VERSION.SDK_INT,
            trigger = LeaveTrigger.USER_LEAVE_HINT,
            playback = bridge.currentPlaybackKind(),
            hasLoadedMedia = bridge.hasActiveMedia(),
            hasPipFeature = hasPipFeature(),
            pipAllowedBySettings = isPipAllowedBySettings(),
            hasVisibleOverlay = hasVisibleOverlay(),
            inPipMode = inPipMode,
            isFinishing = isFinishing || isDestroyed,
        )
        if (outcome.action == BackgroundAction.ENTER_PIP) {
            val prevWebVis = webView.visibility
            webView.visibility = View.GONE
            val entered = try {
                enterPictureInPictureMode(buildPipParams())
            } catch (_: Exception) {
                false
            }
            if (!entered) {
                webView.visibility = prevWebVis
            }
        }
    }

    @RequiresApi(Build.VERSION_CODES.S)
    override fun onPictureInPictureUiStateChanged(pipState: PictureInPictureUiState) {
        super.onPictureInPictureUiStateChanged(pipState)
        if (isTv) return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) return
        if (pipState.isTransitioningToPip) {
            webView.visibility = View.GONE
        } else if (!isInPictureInPictureMode && isActivityStarted) {
            // The way to the small window was broken off: the page comes back.
            restoreSurfaceAfterBackground()
        }
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        if (isTv) return
        inPipMode = isInPictureInPictureMode
        updateStayAwake()
        if (::appUpdater.isInitialized) {
            appUpdater.onPipChanged(isInPictureInPictureMode)
        }
        if (isInPictureInPictureMode) {
            cancelPhoneBackgroundTimers()
            if (webViewPaused) {
                webView.onResume()
                webViewPaused = false
            }
            webView.visibility = View.GONE
            updatePipParams()
        } else {
            val returningToFullscreen =
                lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) && isActivityStarted
            if (returningToFullscreen) {
                cancelPhoneBackgroundTimers()
                if (PhonePlaybackPolicy.shouldRestoreWebViewOnPipExit(
                        isActivityStarted = true,
                        hasVisibleOverlay = hasVisibleOverlay(),
                        hasServer = !activeServerBase.isNullOrBlank(),
                    )
                ) {
                    webView.visibility = View.VISIBLE
                    webView.invalidate()
                }
                applyPhoneTurnState()
                if (!hasVisibleOverlay()) {
                    ensureWebViewFocus()
                } else {
                    ensureOverlayFocus()
                }
            } else if (::bridge.isInitialized) {
                bridge.onHostStopped()
                if (bridge.hasActiveMedia()) {
                    bridge.pauseForBackground()
                }
            }
            updatePipParams()
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (::bridge.isInitialized && SwapPlan.shouldDropWarmOnTrimMemory(level, inPipMode)) {
            bridge.onTrimMemory()
        }
    }

    @Suppress("DEPRECATION")
    override fun onLowMemory() {
        super.onLowMemory()
        if (::bridge.isInitialized) {
            bridge.onTrimMemory()
        }
    }

    private fun cancelPhoneBackgroundTimers() {
        mainHandler.removeCallbacks(delayedWebViewPause)
        mainHandler.removeCallbacks(delayedDecoderRelease)
    }

    private fun registerPhoneReceivers() {
        if (isTv) return
        if (!screenOffReceiverRegistered) {
            try {
                ContextCompat.registerReceiver(
                    this,
                    screenOffReceiver,
                    IntentFilter(Intent.ACTION_SCREEN_OFF).apply { addAction(Intent.ACTION_SCREEN_ON) },
                    ContextCompat.RECEIVER_NOT_EXPORTED,
                )
                screenOffReceiverRegistered = true
            } catch (_: Exception) { /* ignore */ }
        }
        if (!buttonReceiverRegistered) {
            try {
                ContextCompat.registerReceiver(
                    this,
                    buttonReceiver,
                    IntentFilter(actionButton(this)),
                    ContextCompat.RECEIVER_NOT_EXPORTED,
                )
                buttonReceiverRegistered = true
            } catch (_: Exception) { /* ignore */ }
        }
    }

    private fun unregisterPhoneReceivers() {
        if (buttonReceiverRegistered) {
            buttonReceiverRegistered = false
            try { unregisterReceiver(buttonReceiver) } catch (_: Exception) { /* ignore */ }
        }
        if (screenOffReceiverRegistered) {
            screenOffReceiverRegistered = false
            try { unregisterReceiver(screenOffReceiver) } catch (_: Exception) { /* ignore */ }
        }
    }

    private fun hasPipFeature(): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    @Suppress("DEPRECATION")
    private fun isPipAllowedBySettings(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false
        return try {
            val appOps = getSystemService(Context.APP_OPS_SERVICE) as? AppOpsManager ?: return false
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                appOps.unsafeCheckOpNoThrow(AppOpsManager.OPSTR_PICTURE_IN_PICTURE, Process.myUid(), packageName)
            } else {
                appOps.checkOpNoThrow(AppOpsManager.OPSTR_PICTURE_IN_PICTURE, Process.myUid(), packageName)
            }
            mode == AppOpsManager.MODE_ALLOWED
        } catch (_: Exception) {
            false
        }
    }

    /** What Android sends back to us when somebody presses this button outside of the app. */
    private fun pressLater(button: FilmButton): PendingIntent = PendingIntent.getBroadcast(
        this,
        REQ_BUTTON + button.ordinal,
        Intent(actionButton(this)).setPackage(packageName).putExtra(EXTRA_BUTTON, button.name),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    private fun makeMediaCard(): MediaCard {
        val open = PendingIntent.getActivity(
            this,
            REQ_OPEN,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val card = MediaCard(
            context = this,
            openApp = open,
            pressLater = ::pressLater,
            press = { button -> if (isActivityStarted) bridge.press(button) },
            goTo = { placeMs -> if (isActivityStarted) bridge.seek(placeMs / 1000.0) },
            fetchPicture = ::fetchCardPicture,
        )
        card.onPicture = ::updateMediaCard
        return card
    }

    private fun updateMediaCard() {
        val card = mediaCard ?: return
        if (isFinishing || isDestroyed) {
            card.hide()
            return
        }
        val words = bridge.filmWords() ?: FilmWords(getString(R.string.app_name), "", "")
        card.show(words, bridge.cardMoment(isOnScreen = isActivityStarted))
    }

    /** Only from the Couch server itself (or a local `/kept/<name>` poster), and never a big one. */
    private fun fetchCardPicture(address: String, done: (Bitmap?) -> Unit) {
        if (!isTv) {
            val keptName = KeepHttp.extractKeptAssetName(address, allowedOrigin)
            if (keptName != null) {
                val km = keepManager
                Thread {
                    val picture = try {
                        val file = km?.resolveKeptAsset(keptName)
                        if (file != null && file.isFile && file.length() in 1L..CARD_PICTURE_MAX_BYTES.toLong()) {
                            decodeSampledCardPicture(file.readBytes())
                        } else {
                            null
                        }
                    } catch (_: Exception) {
                        null
                    }
                    runOnUiThread { if (!isDestroyed) done(picture) }
                }.start()
                return
            }
        }
        val origin = originOf(Uri.parse(address))
        if (origin == null || origin != allowedOrigin) {
            done(null)
            return
        }
        Thread {
            val picture = try {
                downloadCardPicture(address)
            } catch (_: Exception) {
                null
            }
            runOnUiThread { if (!isDestroyed) done(picture) }
        }.start()
    }

    private fun decodeSampledCardPicture(all: ByteArray): Bitmap? {
        val size = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(all, 0, all.size, size)
        if (size.outWidth <= 0) return null
        val how = BitmapFactory.Options().apply {
            inSampleSize = MediaCardPolicy.pictureSample(size.outWidth, CARD_PICTURE_WIDTH)
        }
        return BitmapFactory.decodeByteArray(all, 0, all.size, how)
    }

    private fun downloadCardPicture(address: String): Bitmap? {
        val conn = (URL(address).openConnection() as HttpURLConnection).apply {
            connectTimeout = CARD_PICTURE_TIMEOUT_MS
            readTimeout = CARD_PICTURE_TIMEOUT_MS
        }
        try {
            if (conn.responseCode != HttpURLConnection.HTTP_OK) return null
            val bytes = ByteArrayOutputStream()
            conn.inputStream.use { input ->
                val piece = ByteArray(16 * 1024)
                while (true) {
                    val count = input.read(piece)
                    if (count < 0) break
                    bytes.write(piece, 0, count)
                    if (bytes.size() > CARD_PICTURE_MAX_BYTES) return null
                }
            }
            return decodeSampledCardPicture(bytes.toByteArray())
        } finally {
            conn.disconnect()
        }
    }

    /** Holds the screen of a phone on for the film, as long as [PhonePlaybackPolicy.awakeFor] says. */
    private fun updateStayAwake() {
        if (isTv) return
        val next = PhonePlaybackPolicy.awakeFor(
            playback = bridge.currentPlaybackKind(),
            hasLoadedMedia = bridge.hasActiveMedia(),
            isTurned = isTurned,
            inPipMode = inPipMode,
        )
        // The few minutes run on, whatever the player says in between.
        if (next == awake && next == Awake.A_WHILE) return
        awake = next
        mainHandler.removeCallbacks(letPhoneRest)
        rootContainer.keepScreenOn = next != Awake.NO
        if (next == Awake.A_WHILE) mainHandler.postDelayed(letPhoneRest, AWAKE_WHILE_MS)
    }

    @RequiresApi(Build.VERSION_CODES.O)
    private fun buildPipAction(iconRes: Int, labelRes: Int, button: FilmButton): RemoteAction {
        val label = getString(labelRes)
        return RemoteAction(Icon.createWithResource(this, iconRes), label, label, pressLater(button))
    }

    @RequiresApi(Build.VERSION_CODES.O)
    private fun buildPipActions(isPlaying: Boolean): List<RemoteAction> {
        val toggleIcon = if (isPlaying) R.drawable.ic_pip_pause else R.drawable.ic_pip_play
        val toggleLabel = if (isPlaying) R.string.pip_pause else R.string.pip_play
        return listOf(
            buildPipAction(R.drawable.ic_pip_back_10, R.string.pip_back_10, FilmButton.BACK),
            buildPipAction(toggleIcon, toggleLabel, FilmButton.PLAY_OR_PAUSE),
            buildPipAction(R.drawable.ic_pip_forward_10, R.string.pip_forward_10, FilmButton.FORWARD),
        )
    }

    @RequiresApi(Build.VERSION_CODES.O)
    private fun buildPipParams(): PictureInPictureParams {
        val ar = bridge.currentVideoAspectRatio()
        val builder = PictureInPictureParams.Builder()
            .setAspectRatio(Rational(ar.width, ar.height))
            .setActions(buildPipActions(bridge.isPlayingNow()))

        val target = playerView.videoSurfaceView ?: playerView
        val rect = Rect()
        if (target.visibility == View.VISIBLE && target.getGlobalVisibleRect(rect) && !rect.isEmpty) {
            builder.setSourceRectHint(rect)
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val autoEnter = PhonePlaybackPolicy.shouldEnableAutoEnterPip(
                isTv = false,
                sdkInt = Build.VERSION.SDK_INT,
                hasPipFeature = hasPipFeature(),
                pipAllowedBySettings = isPipAllowedBySettings(),
                playback = bridge.currentPlaybackKind(),
                hasVisibleOverlay = hasVisibleOverlay(),
                isFinishing = isFinishing || isDestroyed,
            )
            builder.setAutoEnterEnabled(autoEnter)
            builder.setSeamlessResizeEnabled(true)
        }
        return builder.build()
    }

    private fun updatePipParams() {
        if (isTv || !::bridge.isInitialized || isFinishing || isDestroyed) return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || !hasPipFeature()) return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S && !inPipMode) return
        try {
            setPictureInPictureParams(buildPipParams())
        } catch (_: Exception) { /* ignore */ }
    }

    private fun onPhonePlaybackMetaChanged() {
        if (isTv) return
        if (::appUpdater.isInitialized) {
            appUpdater.onLoadedMediaChanged(bridge.hasActiveMedia())
        }
        updatePipParams()
        updateMediaCard()
        updateStayAwake()
    }

    private fun restoreSurfaceAfterBackground() {
        if (!bridge.hasActiveMedia()) {
            playerView.visibility = View.GONE
            if (isTv) rootContainer.keepScreenOn = false else updateStayAwake()
            webView.setBackgroundColor(Color.BLACK)
        }
        if (!inPipMode && !hasVisibleOverlay() && !activeServerBase.isNullOrBlank()) {
            webView.visibility = View.VISIBLE
            webView.invalidate()
        }
    }

    private fun hasVisibleOverlay(): Boolean =
        setupOverlay.visibility == View.VISIBLE ||
            offlineOverlay.visibility == View.VISIBLE ||
            updatePermOverlay.visibility == View.VISIBLE

    private fun ensureWebViewFocus() {
        if (hasVisibleOverlay() || inPipMode) return
        webView.visibility = View.VISIBLE
        if (!webView.hasFocus()) {
            webView.requestFocus()
        }
        webView.post {
            if (!isFinishing && !isDestroyed && !inPipMode && !hasVisibleOverlay() && !webView.hasFocus()) {
                webView.requestFocus()
            }
        }
    }

    private fun ensureOverlayFocus() {
        when {
            updatePermOverlay.visibility == View.VISIBLE -> {
                if (!btnUpdateAllow.hasFocus() && !btnUpdateLater.hasFocus()) {
                    btnUpdateAllow.requestFocus()
                }
            }
            offlineOverlay.visibility == View.VISIBLE -> {
                if (!btnRetry.hasFocus() && !btnChange.hasFocus()) {
                    btnRetry.requestFocus()
                }
            }
            setupOverlay.visibility == View.VISIBLE -> {
                if (!setupOverlay.hasFocus()) {
                    serverInput.requestFocus()
                }
            }
        }
    }

    private fun detectTv(): Boolean {
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    private fun detectWebViewChromiumMajor(): Int? {
        val pkgVersion = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            try {
                WebView.getCurrentWebViewPackage()?.versionName
            } catch (_: Exception) {
                null
            }
        } else {
            null
        }
        val ua = try {
            webView.settings.userAgentString
        } catch (_: Exception) {
            null
        }
        return WebViewCompat.parseChromiumMajor(pkgVersion, ua)
    }

    private fun applySystemBars() {
        val hideBars = isTv || isTurned
        WindowCompat.setDecorFitsSystemWindows(window, !hideBars)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        if (hideBars) {
            controller.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.hide(WindowInsetsCompat.Type.systemBars())
        } else {
            controller.show(WindowInsetsCompat.Type.systemBars())
        }
    }

    private fun setPhoneTurn(on: Boolean) {
        if (isTv) return
        isTurned = on
        applyPhoneTurnState()
        updateStayAwake()
    }

    private fun applyPhoneTurnState() {
        if (isTv || inPipMode) return
        requestedOrientation = if (isTurned) {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val attrs = window.attributes
            attrs.layoutInDisplayCutoutMode = if (isTurned) {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            } else {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT
            }
            window.attributes = attrs
        }
        applySystemBars()
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun configureWebView() {
        webView.setBackgroundColor(Color.BLACK)
        webView.isFocusable = true
        webView.isFocusableInTouchMode = true
        // The page shows by itself where the remote is. Android would draw a thin line round the whole picture, films included.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            webView.defaultFocusHighlightEnabled = false
        }
        // Prevent Android's built-in WebView long-press selection/menu from swallowing held OK on TV.
        webView.isLongClickable = false
        webView.setOnLongClickListener { true }

        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            mediaPlaybackRequiresUserGesture = false
            allowFileAccess = false
            allowContentAccess = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            loadWithOverviewMode = true
            useWideViewPort = true
        }

        webView.addJavascriptInterface(door, "CouchAndroid")
        webView.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(
                view: WebView,
                request: WebResourceRequest,
            ): WebResourceResponse? {
                if (request.isForMainFrame) doorGate.resetForMainPage()
                if (isTv) return null
                val opm = offlinePageManager ?: return null
                val km = keepManager ?: return null
                return opm.intercept(request, allowedOrigin, km)
            }

            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                if (url.startsWith("http://", ignoreCase = true) || url.startsWith("https://", ignoreCase = true)) {
                    mainFrameFailed = false
                    serverAnsweredThisLoad = false
                }
                // A page that is loaded again knows nothing of the film the old one had on: without this it plays on behind it.
                if (bridge.hasActiveMedia()) {
                    bridge.stopInternal()
                } else {
                    bridge.cancelSwapAndWarm()
                }
                voiceController.onPageLeave()
                isKeyboardOpen = false // a new page has not heard of any keyboard
                if (!isTv && isTurned) {
                    setPhoneTurn(false)
                }
            }

            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                val reqOrigin = originOf(request.url)
                return allowedOrigin != null && reqOrigin != allowedOrigin
            }

            override fun onPageCommitVisible(view: WebView, url: String) {
                if (!mainFrameFailed) {
                    onServerAnswered(url)
                }
            }

            override fun onPageFinished(view: WebView, url: String) {
                if (mainFrameFailed) return
                lastLoadedUrl = url
                onServerAnswered(url)
                if (!hasVisibleOverlay()) {
                    ensureWebViewFocus()
                }
            }

            override fun onReceivedError(
                view: WebView,
                request: WebResourceRequest,
                error: WebResourceError,
            ) {
                if (request.isForMainFrame) {
                    mainFrameFailed = true
                    showOffline()
                }
            }

            override fun onReceivedHttpError(
                view: WebView,
                request: WebResourceRequest,
                errorResponse: WebResourceResponse,
            ) {
                if (request.isForMainFrame && errorResponse.statusCode >= 500) {
                    mainFrameFailed = true
                    showOffline()
                }
            }

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                if (view != webView) return true
                val didCrash = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) detail.didCrash() else true
                val resumeUrl = lastLoadedUrl ?: activeServerBase?.let { legacyChooser.resolveUrl(it, isTv) }
                CrashStore.recordRendererGone(this@MainActivity, didCrash, resumeUrl)
                recoverDeadWebView(resumeUrl)
                return true
            }
        }
    }

    private fun onServerAnswered(loadedUrl: String) {
        if (serverAnsweredThisLoad || mainFrameFailed) return
        if (loadedUrl.startsWith("about:") || loadedUrl.startsWith("chrome-error:")) return
        serverAnsweredThisLoad = true

        val fromOfflineCopy = !isTv && offlinePageManager?.isServingOfflineVisit() == true
        if (fromOfflineCopy) {
            ensurePhoneKeepStartedAfterPage()
            if (!hasVisibleOverlay()) {
                ensureWebViewFocus()
            }
            return
        }

        val unsaved = pendingUnsavedServer
        if (!unsaved.isNullOrBlank()) {
            saveUrl(unsaved)
            pendingUnsavedServer = null
        }

        val serverBase = activeServerBase
        if (!serverBase.isNullOrBlank()) {
            appUpdater.startForServer(serverBase)
            if (!isTv && !offlineSyncTriggeredThisStart) {
                offlineSyncTriggeredThisStart = true
                offlinePageManager?.syncInBackground(serverBase, loadedUrl)
            }
        }

        if (!isTv) {
            ensurePhoneKeepStartedAfterPage()
        }

        // First start: ask "install unknown apps" right after the server answers, before the
        // page gets focus, while the installer is still holding the remote.
        val showedPerm = appUpdater.maybePromptPermissionOnFirstServerReady()
        if (!showedPerm && !hasVisibleOverlay()) {
            ensureWebViewFocus()
        }
    }

    private fun ensurePhoneKeepStartedAfterPage() {
        if (isTv) return
        val km = keepManager ?: return
        if (!keepListenersAttached) {
            keepListenersAttached = true
            km.addKeptEventListener(keptEventListener)
            km.networkMonitor.addListener(onlineEventListener)
        }
        if (!phoneKeepStartedAfterPage) {
            phoneKeepStartedAfterPage = true
            km.setActivityForeground(isActivityStarted)
            km.onAppOpenedAsync(activeServerBase)
        }
    }

    private fun syncDoorScript(origin: String?) {
        if (!doorGate.canUseWord) return
        if (origin != null && origin == doorScriptOrigin && doorScriptHandler != null) return
        doorScriptHandler?.let {
            try { it.remove() } catch (_: Exception) { /* ignore */ }
        }
        doorScriptHandler = null
        doorScriptOrigin = null
        if (origin.isNullOrBlank()) return
        doorScriptHandler = try {
            AndroidXWebViewCompat.addDocumentStartJavaScript(webView, doorGate.documentStartScript(), setOf(origin))
        } catch (_: Exception) {
            null // a name that WebView takes as an address and not as a rule
        }
        doorGate.wordArrives(doorScriptHandler != null)
        doorScriptOrigin = origin
    }

    private fun loadMainPage(url: String) {
        syncDoorScript(allowedOrigin ?: originOf(Uri.parse(url)))
        doorGate.resetForMainPage()
        webView.loadUrl(url)
    }

    private fun resolveKeptSubtitleUrl(raw: String): String? {
        if (isTv) return null
        val name = KeepHttp.extractKeptAssetName(raw, allowedOrigin) ?: return null
        val file = keepManager?.resolveKeptAsset(name) ?: return null
        return Uri.fromFile(file).toString()
    }

    private fun maybeRequestNotificationPermission() {
        if (isTv || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (askedNotificationPermission) return
        val granted = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.POST_NOTIFICATIONS,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            askedNotificationPermission = true
            return
        }
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        if (prefs.getBoolean(KEY_NOTIF_PERM_ASKED, false)) {
            askedNotificationPermission = true
            return
        }
        askedNotificationPermission = true
        prefs.edit().putBoolean(KEY_NOTIF_PERM_ASKED, true).apply()
        runOnUiThread {
            if (!isFinishing && !isDestroyed) {
                try {
                    notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                } catch (_: Exception) { /* ignore */ }
            }
        }
    }

    private fun recoverDeadWebView(resumeUrl: String?) {
        voiceController.onPageLeave()
        if (!isTv && isTurned) {
            setPhoneTurn(false)
        }
        bridge.stopInternal()
        val oldView = webView
        val idx = rootContainer.indexOfChild(oldView).coerceAtLeast(1)
        val lp = oldView.layoutParams ?: FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT,
        )
        doorScriptHandler?.let {
            try { it.remove() } catch (_: Exception) { /* ignore */ }
        }
        doorScriptHandler = null
        doorScriptOrigin = null
        try {
            oldView.removeJavascriptInterface("CouchAndroid")
            rootContainer.removeView(oldView)
            oldView.destroy()
        } catch (_: Exception) { /* ignore */ }

        val fresh = WebView(this)
        fresh.id = R.id.web_view
        fresh.visibility = if (inPipMode) View.GONE else View.VISIBLE
        rootContainer.addView(fresh, idx, lp)
        webView = fresh
        bridge.attachWebView(fresh)
        configureWebView()

        if (!resumeUrl.isNullOrBlank()) {
            mainFrameFailed = false
            serverAnsweredThisLoad = false
            loadMainPage(resumeUrl)
            ensureWebViewFocus()
        } else {
            val saved = readSavedUrl()
            if (!saved.isNullOrBlank()) {
                openServer(saved, saveOnAnswer = false)
            } else {
                showSetup(allowCancel = false)
            }
        }
    }

    private fun wireButtons() {
        btnConnect.setOnClickListener { submitSetup() }
        btnCancel.setOnClickListener {
            val saved = readSavedUrl()
            if (!saved.isNullOrBlank()) openServer(saved, saveOnAnswer = false)
        }
        btnRetry.setOnClickListener {
            val target = lastAttemptRaw
                ?: readSavedUrl()
                ?: ShellConfig.normalizeDefaultServer(BuildConfig.DEFAULT_SERVER)
            if (!target.isNullOrBlank()) connectAddress(target) else showSetup(allowCancel = false)
        }
        btnChange.setOnClickListener {
            showSetup(allowCancel = !readSavedUrl().isNullOrBlank())
        }
        btnUpdateAllow.setOnClickListener {
            updatePermOverlay.visibility = View.GONE
            updatePipParams()
            appUpdater.onInstallPermissionOpened()
            val opened = openInstallPermissionSettings()
            if (!opened) {
                appUpdater.onInstallSettingsUnavailable()
                ensureWebViewFocus()
            }
        }
        btnUpdateLater.setOnClickListener {
            updatePermOverlay.visibility = View.GONE
            updatePipParams()
            appUpdater.onInstallPermissionDismissed()
            ensureWebViewFocus()
        }
        serverInput.setOnEditorActionListener { _, actionId, event ->
            if (actionId == EditorInfo.IME_ACTION_GO ||
                actionId == EditorInfo.IME_ACTION_DONE ||
                (event?.keyCode == KeyEvent.KEYCODE_ENTER && event.action == KeyEvent.ACTION_DOWN)
            ) {
                submitSetup()
                true
            } else {
                false
            }
        }
    }

    /**
     * Opens the system screen where the user allows installs from this app.
     * Android TV devices often lack the per-package screen, so falls back in order:
     * 1. ACTION_MANAGE_UNKNOWN_APP_SOURCES with package:<packageName>
     * 2. ACTION_MANAGE_UNKNOWN_APP_SOURCES without URI
     * 3. ACTION_SECURITY_SETTINGS
     * 4. ACTION_SETTINGS
     * Returns false if none of them can be opened (caller hides the prompt permanently).
     */
    private fun openInstallPermissionSettings(): Boolean {
        val candidates = ArrayList<Intent>(4)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            candidates.add(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName")),
            )
            candidates.add(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES))
        }
        candidates.add(Intent(Settings.ACTION_SECURITY_SETTINGS))
        candidates.add(Intent(Settings.ACTION_SETTINGS))

        for (intent in candidates) {
            try {
                startActivity(intent)
                return true
            } catch (_: Exception) {
                // Try the next fallback screen.
            }
        }
        return false
    }

    private fun showUpdatePermissionOverlay() {
        if (isFinishing || isDestroyed || inPipMode || bridge.isPlaybackActive()) return
        if (setupOverlay.visibility == View.VISIBLE || offlineOverlay.visibility == View.VISIBLE) return
        updatePermOverlay.visibility = View.VISIBLE
        updatePipParams()
        // The page may just have opened the keyboard for its code. It asks for it again once this question is gone.
        if (isTv) hideKeyboard()
        btnUpdateAllow.requestFocus()
        btnUpdateAllow.post {
            if (!isFinishing && !isDestroyed && updatePermOverlay.visibility == View.VISIBLE) {
                btnUpdateAllow.requestFocus()
            }
        }
    }

    private fun wireBackNavigation() {
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (updatePermOverlay.visibility == View.VISIBLE) {
                    btnUpdateLater.performClick()
                    return
                }
                if (setupOverlay.visibility == View.VISIBLE) {
                    val saved = readSavedUrl()
                    if (btnCancel.visibility == View.VISIBLE && !saved.isNullOrBlank()) {
                        openServer(saved, saveOnAnswer = false)
                    } else {
                        finish()
                    }
                    return
                }
                if (offlineOverlay.visibility == View.VISIBLE) {
                    finish()
                    return
                }
                webView.evaluateJavascript(
                    "(function(){if(window.__couchPlayerDispatch){window.__couchPlayerDispatch('key',{action:'back'});return 'handled';}return 'none';})()",
                ) { result ->
                    if (result != "\"handled\"") {
                        if (webView.canGoBack()) webView.goBack() else finish()
                    }
                }
            }
        })
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (!hasVisibleOverlay()) {
            val code = event.keyCode
            // Ensure arrows and OK always land in WebView immediately after any overlay or Home return.
            if (code == KeyEvent.KEYCODE_DPAD_UP ||
                code == KeyEvent.KEYCODE_DPAD_DOWN ||
                code == KeyEvent.KEYCODE_DPAD_LEFT ||
                code == KeyEvent.KEYCODE_DPAD_RIGHT
            ) {
                if (!webView.hasFocus()) {
                    webView.requestFocus()
                }
                return super.dispatchKeyEvent(event)
            }

            // Translate TV remote OK (DPAD_CENTER / NUMPAD_ENTER / ENTER) cleanly into KEYCODE_ENTER
            // preserving ACTION_DOWN, key repeatCount, and ACTION_UP (without Android long-press hijacking)
            // so holding OK reaches the page and opens its context menu.
            if ((event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP) &&
                (code == KeyEvent.KEYCODE_DPAD_CENTER ||
                    code == KeyEvent.KEYCODE_NUMPAD_ENTER ||
                    code == KeyEvent.KEYCODE_ENTER)
            ) {
                if (!webView.hasFocus()) {
                    webView.requestFocus()
                }
                val cleanFlags = event.flags and
                    (KeyEvent.FLAG_LONG_PRESS or KeyEvent.FLAG_CANCELED or KeyEvent.FLAG_CANCELED_LONG_PRESS).inv()
                val translated = KeyEvent(
                    event.downTime,
                    event.eventTime,
                    event.action,
                    KeyEvent.KEYCODE_ENTER,
                    event.repeatCount,
                    event.metaState,
                    event.deviceId,
                    event.scanCode,
                    cleanFlags,
                    event.source,
                )
                return webView.dispatchKeyEvent(translated)
            }

            // Earbuds and headphones on a phone: the same as on the card in the top bar, for a film and for live TV.
            if (!isTv && bridge.hasActiveMedia()) {
                val button = MediaCardPolicy.buttonFor(code)
                if (button != null) {
                    if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) bridge.press(button)
                    return true
                }
            }

            if (event.action == KeyEvent.ACTION_DOWN) {
                val mediaAction = when (code) {
                    KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> "playPause"
                    KeyEvent.KEYCODE_MEDIA_PLAY -> "play"
                    KeyEvent.KEYCODE_MEDIA_PAUSE -> "pause"
                    KeyEvent.KEYCODE_MEDIA_STOP -> "stop"
                    KeyEvent.KEYCODE_MEDIA_REWIND -> "rewind"
                    KeyEvent.KEYCODE_MEDIA_FAST_FORWARD -> "fastForward"
                    KeyEvent.KEYCODE_MEDIA_PREVIOUS -> "previous"
                    KeyEvent.KEYCODE_MEDIA_NEXT -> "next"
                    KeyEvent.KEYCODE_CAPTIONS -> "subtitles"
                    else -> null
                }
                if (mediaAction != null) {
                    bridge.dispatchKey(mediaAction)
                    return true
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    // -------------------------------------------------------------------------
    // System DownloadManager handover (Android phone/tablet only, https only)
    // -------------------------------------------------------------------------

    private fun requestDownload(address: String, name: String): Boolean {
        if (isTv) return false
        val trimmed = address.trim()
        val uri = try { Uri.parse(trimmed) } catch (_: Exception) { return false }
        if (!uri.scheme.equals("https", ignoreCase = true) || uri.host.isNullOrBlank()) {
            return false
        }
        if (applicationContext.getSystemService(Context.DOWNLOAD_SERVICE) !is DownloadManager) {
            return false
        }

        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.WRITE_EXTERNAL_STORAGE,
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                if (askedStoragePermission) return false
                askedStoragePermission = true
                pendingDownload = trimmed to name
                runOnUiThread {
                    if (!isFinishing && !isDestroyed) {
                        storagePermissionLauncher.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
                    }
                }
                return true
            }
        }

        enqueueDownloadAsync(trimmed, name)
        return true
    }

    private fun enqueueDownloadAsync(urlStr: String, rawName: String) {
        val appCtx = applicationContext
        Thread {
            val dm = appCtx.getSystemService(Context.DOWNLOAD_SERVICE) as? DownloadManager ?: return@Thread
            val (baseName, givenExt) = sanitizeDownloadBase(rawName)
            val answerExt = probeAnswerExtension(urlStr)
            val urlExt = extensionFromPath(Uri.parse(urlStr).path)
            val ext = answerExt ?: urlExt ?: givenExt ?: "mkv"
            val finalName = "$baseName.$ext"
            val mimeType = mimeForExtension(ext)

            try {
                val request = DownloadManager.Request(Uri.parse(urlStr))
                    .setTitle(finalName)
                    .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED)
                    .setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, finalName)
                    .setAllowedOverMetered(true)
                    .setAllowedOverRoaming(true)
                if (mimeType != null) {
                    request.setMimeType(mimeType)
                }
                dm.enqueue(request)
            } catch (_: Exception) { /* ignore */ }
        }.start()
    }

    private fun sanitizeDownloadBase(rawName: String): Pair<String, String?> {
        val sb = StringBuilder(rawName.length)
        for (ch in rawName) {
            if (ch.isLetter() || ch.isDigit() || ch == ' ' || ch == '.' || ch == '-') {
                sb.append(ch)
            } else {
                sb.append(' ')
            }
        }
        var cleaned = sb.toString()
            .replace(Regex("\\s+"), " ")
            .replace(Regex("\\.{2,}"), ".")
            .trim { it == ' ' || it == '.' || it == '-' }

        var givenExt: String? = null
        val lower = cleaned.lowercase(Locale.US)
        when {
            lower.endsWith(".mkv") -> {
                givenExt = "mkv"
                cleaned = cleaned.dropLast(4)
            }
            lower.endsWith(".mp4") -> {
                givenExt = "mp4"
                cleaned = cleaned.dropLast(4)
            }
        }

        cleaned = cleaned
            .trim { it == ' ' || it == '.' || it == '-' }
            .take(MAX_FILENAME_BASE)
            .trim { it == ' ' || it == '.' || it == '-' }

        if (cleaned.isEmpty()) cleaned = "download"
        return cleaned to givenExt
    }

    private fun probeAnswerExtension(urlStr: String): String? {
        var conn: HttpURLConnection? = null
        return try {
            conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
                requestMethod = "HEAD"
                connectTimeout = DOWNLOAD_HEAD_TIMEOUT_MS
                readTimeout = DOWNLOAD_HEAD_TIMEOUT_MS
                instanceFollowRedirects = true
            }
            conn.connect()
            extensionFromDisposition(conn.getHeaderField("Content-Disposition"))
                ?: extensionFromContentType(conn.contentType)
                ?: extensionFromPath(conn.url?.path)
        } catch (_: Exception) {
            null
        } finally {
            conn?.disconnect()
        }
    }

    private fun extensionFromDisposition(header: String?): String? {
        if (header.isNullOrBlank()) return null
        val starMatch = Regex("""filename\*\s*=\s*(?:[^']*')?[^']*'([^;\s]+)""", RegexOption.IGNORE_CASE)
            .find(header)
        if (starMatch != null) {
            val decoded = try {
                URLDecoder.decode(starMatch.groupValues[1], "UTF-8")
            } catch (_: Exception) {
                starMatch.groupValues[1]
            }
            extensionFromPath(decoded)?.let { return it }
        }
        val plainMatch = Regex("""filename\s*=\s*"?([^";\r\n]+)"?""", RegexOption.IGNORE_CASE)
            .find(header)
        if (plainMatch != null) {
            extensionFromPath(plainMatch.groupValues[1].trim())?.let { return it }
        }
        return null
    }

    private fun extensionFromContentType(contentType: String?): String? {
        val mime = contentType?.substringBefore(';')?.trim()?.lowercase(Locale.US) ?: return null
        return when (mime) {
            "video/x-matroska", "audio/x-matroska", "application/x-matroska" -> "mkv"
            "video/mp4", "video/x-m4v" -> "mp4"
            "video/webm" -> "webm"
            "video/mp2t" -> "ts"
            "video/quicktime" -> "mov"
            "video/x-msvideo" -> "avi"
            else -> null
        }
    }

    private fun extensionFromPath(path: String?): String? {
        if (path.isNullOrBlank()) return null
        val lastSegment = path.substringAfterLast('/')
        val dot = lastSegment.lastIndexOf('.')
        if (dot <= 0 || dot >= lastSegment.length - 1) return null
        val ext = lastSegment.substring(dot + 1).lowercase(Locale.US)
        return if (ext in SAFE_VIDEO_EXTENSIONS) ext else null
    }

    private fun mimeForExtension(ext: String): String? = when (ext) {
        "mkv" -> "video/x-matroska"
        "mp4", "m4v" -> "video/mp4"
        "webm" -> "video/webm"
        "ts" -> "video/mp2t"
        "mov" -> "video/quicktime"
        "avi" -> "video/x-msvideo"
        else -> null
    }

    // -------------------------------------------------------------------------
    // Server address storage, https-first probing & legacy `/t56/` selection
    // -------------------------------------------------------------------------

    private fun readSavedUrl(): String? =
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).getString(KEY_SERVER_URL, null)

    private fun saveUrl(url: String) {
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_SERVER_URL, url)
            .apply()
    }

    private fun isUrlReachable(urlStr: String): Boolean {
        var conn: HttpURLConnection? = null
        return try {
            conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
                requestMethod = "HEAD"
                connectTimeout = PROBE_TIMEOUT_MS
                readTimeout = PROBE_TIMEOUT_MS
                instanceFollowRedirects = true
            }
            val code = conn.responseCode
            code in 100..599
        } catch (_: Exception) {
            false
        } finally {
            conn?.disconnect()
        }
    }

    private fun isT56Reachable(t56Url: String): Boolean {
        fun tryMethod(method: String): Int {
            var conn: HttpURLConnection? = null
            return try {
                conn = (URL(t56Url).openConnection() as HttpURLConnection).apply {
                    requestMethod = method
                    connectTimeout = PROBE_TIMEOUT_MS
                    readTimeout = PROBE_TIMEOUT_MS
                    instanceFollowRedirects = true
                }
                conn.responseCode
            } catch (_: Exception) {
                -1
            } finally {
                conn?.disconnect()
            }
        }
        val headCode = tryMethod("HEAD")
        if (headCode in 200..299) return true
        if (headCode == HttpURLConnection.HTTP_BAD_METHOD) {
            return tryMethod("GET") in 200..299
        }
        return false
    }

    private fun originOf(uri: Uri): String? {
        val scheme = uri.scheme?.lowercase(Locale.US) ?: return null
        val host = uri.host?.lowercase(Locale.US) ?: return null
        val port = when {
            uri.port == -1 -> ""
            scheme == "https" && uri.port == 443 -> ""
            scheme == "http" && uri.port == 80 -> ""
            else -> ":${uri.port}"
        }
        return "$scheme://$host$port"
    }

    private fun showSetup(allowCancel: Boolean) {
        probeSeq.incrementAndGet()
        voiceController.onPageLeave()
        if (!isTv && isTurned) {
            setPhoneTurn(false)
        }
        bridge.stopInternal()
        offlineOverlay.visibility = View.GONE
        updatePermOverlay.visibility = View.GONE
        webView.visibility = View.GONE
        setupOverlay.visibility = View.VISIBLE
        applyTvTyping()
        updatePipParams()
        setupError.text = ""
        serverInput.setText(
            ShellConfig.setupInitialText(lastAttemptRaw, readSavedUrl(), BuildConfig.DEFAULT_SERVER),
        )
        btnCancel.visibility = if (allowCancel) View.VISIBLE else View.GONE
        serverInput.requestFocus()
    }

    /**
     * Somebody types on a television in the keyboard of the television itself, which lies over the lower half.
     * The page hears when it comes and goes. Only Android 11 and newer tell it; before that the page finds out by itself.
     */
    private fun watchTvKeyboard() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        ViewCompat.setOnApplyWindowInsetsListener(rootContainer) { view, insets ->
            val isOpen = insets.isVisible(WindowInsetsCompat.Type.ime()) && !hasVisibleOverlay()
            if (isOpen != isKeyboardOpen) {
                isKeyboardOpen = isOpen
                bridge.dispatchKeyboard(isOpen)
            }
            ViewCompat.onApplyWindowInsets(view, insets)
        }
    }

    /** The page keeps its place behind the keyboard. The address field of the app itself moves up when it must. */
    private fun applyTvTyping() {
        if (!isTv) return
        window.setSoftInputMode(
            if (setupOverlay.visibility == View.VISIBLE) {
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_PAN
            } else {
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING
            },
        )
    }

    /** Opens the keyboard once the page really has a field to type in: that news takes a moment to arrive. */
    private fun showTvKeyboard(triesLeft: Int = KEYBOARD_TRIES) {
        if (!isTv || !isActivityStarted || isFinishing || isDestroyed) return
        if (hasVisibleOverlay() || webView.visibility != View.VISIBLE) return
        if (!webView.hasFocus()) webView.requestFocus()
        if (webView.onCheckIsTextEditor()) {
            (getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)?.showSoftInput(webView, 0)
        } else if (triesLeft > 0) {
            webView.postDelayed({ showTvKeyboard(triesLeft - 1) }, KEYBOARD_TRY_MS)
        }
    }

    /** The system keyboard of the address field would otherwise stay on top of the page. */
    private fun hideKeyboard() {
        serverInput.clearFocus()
        (getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)
            ?.hideSoftInputFromWindow(rootContainer.windowToken, 0)
    }

    private fun showOffline() {
        voiceController.onPageLeave()
        if (!isTv && isTurned) {
            setPhoneTurn(false)
        }
        bridge.stopInternal()
        hideKeyboard()
        setupOverlay.visibility = View.GONE
        applyTvTyping()
        updatePermOverlay.visibility = View.GONE
        webView.visibility = View.GONE
        offlineOverlay.visibility = View.VISIBLE
        updatePipParams()
        btnRetry.requestFocus()
        mainHandler.removeCallbacks(lookAgain)
        mainHandler.postDelayed(lookAgain, LOOK_AGAIN_MS)
    }

    /** Quietly, so that nothing on the screen moves before there is something to show. */
    private fun lookWhetherBack() {
        mainHandler.removeCallbacks(lookAgain)
        if (offlineOverlay.visibility != View.VISIBLE || !isActivityStarted) return
        val raw = lastAttemptRaw ?: readSavedUrl() ?: ShellConfig.normalizeDefaultServer(BuildConfig.DEFAULT_SERVER)
        val candidates = raw?.let { ShellConfig.parseAddressCandidates(it) } ?: return
        val seq = probeSeq.get()
        Thread {
            val isBack = candidates.any { isAnswering(it) }
            runOnUiThread {
                val isStillWaiting = !isFinishing && !isDestroyed && isActivityStarted &&
                    probeSeq.get() == seq && offlineOverlay.visibility == View.VISIBLE
                if (!isStillWaiting) return@runOnUiThread
                if (isBack) connectAddress(raw) else mainHandler.postDelayed(lookAgain, LOOK_AGAIN_MS)
            }
        }.start()
    }

    /** Couch itself answers, and not a gateway in front of it that says it is away. */
    private fun isAnswering(urlStr: String): Boolean {
        var conn: HttpURLConnection? = null
        return try {
            conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
                requestMethod = "HEAD"
                connectTimeout = PROBE_TIMEOUT_MS
                readTimeout = PROBE_TIMEOUT_MS
            }
            conn.responseCode in 200..499
        } catch (_: Exception) {
            false
        } finally {
            conn?.disconnect()
        }
    }

    private fun openServer(baseUrl: String, saveOnAnswer: Boolean) {
        val seq = probeSeq.incrementAndGet()
        voiceController.onPageLeave()
        if (!isTv && isTurned) {
            setPhoneTurn(false)
        }
        val uri = Uri.parse(baseUrl)
        allowedOrigin = originOf(uri)
        activeServerBase = baseUrl
        syncDoorScript(allowedOrigin)
        if (!isTv) {
            offlinePageManager?.resetVisitState()
            offlineSyncTriggeredThisStart = false
            keepManager?.setServerBaseUrl(baseUrl)
        }
        pendingUnsavedServer = if (saveOnAnswer) baseUrl else null
        mainFrameFailed = false
        serverAnsweredThisLoad = false

        hideKeyboard()
        setupOverlay.visibility = View.GONE
        applyTvTyping()
        offlineOverlay.visibility = View.GONE
        updatePermOverlay.visibility = View.GONE
        webView.visibility = if (inPipMode) View.GONE else View.VISIBLE
        updatePipParams()

        if (!WebViewCompat.needsLegacyBundle(webViewChromiumMajor)) {
            val targetUrl = WebViewCompat.buildAppUrl(baseUrl, isTv, useLegacyT56 = false)
            lastLoadedUrl = targetUrl
            loadMainPage(targetUrl)
            return
        }

        // Old WebView: probe `<server>/t56/` once per start off the UI thread, falling back to `/`
        // (or on a phone without a connection / failed probe, to the cached offline copy's basePath).
        Thread {
            val targetUrl = if (isTv) {
                legacyChooser.resolveUrl(baseUrl, true)
            } else {
                val online = keepManager?.networkMonitor?.isOnlineNow() != false
                val probed = if (online) legacyChooser.shouldUseLegacy(baseUrl) else null
                val cachedBase = if (!online || probed != true) {
                    offlinePageManager?.cachedBasePathForOrigin(baseUrl)
                } else {
                    null
                }
                val useLegacy = PhonePlaybackPolicy.shouldUseLegacyOfflineAware(online, probed, cachedBase)
                WebViewCompat.buildAppUrl(baseUrl, isTv = false, useLegacyT56 = useLegacy)
            }
            runOnUiThread {
                if (isFinishing || isDestroyed || probeSeq.get() != seq) return@runOnUiThread
                lastLoadedUrl = targetUrl
                loadMainPage(targetUrl)
            }
        }.start()
    }

    private fun connectAddress(raw: String) {
        val candidates = ShellConfig.parseAddressCandidates(raw)
        if (candidates == null) {
            showSetup(allowCancel = !readSavedUrl().isNullOrBlank())
            setupError.setText(R.string.setup_bad_address)
            serverInput.requestFocus()
            return
        }

        lastAttemptRaw = raw.trim()
        val seq = probeSeq.incrementAndGet()

        if (candidates.size == 1) {
            openServer(candidates[0], saveOnAnswer = true)
            return
        }

        hideKeyboard()
        setupOverlay.visibility = View.GONE
        applyTvTyping()
        offlineOverlay.visibility = View.GONE
        updatePermOverlay.visibility = View.GONE
        webView.visibility = View.GONE

        Thread {
            var resolved: String? = null
            for (candidate in candidates) {
                if (probeSeq.get() != seq) return@Thread
                if (isUrlReachable(candidate)) {
                    resolved = candidate
                    break
                }
            }
            runOnUiThread {
                if (isFinishing || isDestroyed || probeSeq.get() != seq) return@runOnUiThread
                if (resolved != null) {
                    saveUrl(resolved)
                    lastAttemptRaw = resolved
                    openServer(resolved, saveOnAnswer = false)
                } else {
                    showOffline()
                }
            }
        }.start()
    }

    private fun submitSetup() {
        val raw = serverInput.text.toString()
        if (ShellConfig.parseAddressCandidates(raw) == null) {
            setupError.setText(R.string.setup_bad_address)
            serverInput.requestFocus()
            return
        }
        setupError.text = ""
        connectAddress(raw)
    }

    override fun onDestroy() {
        probeSeq.incrementAndGet()
        cancelPhoneBackgroundTimers()
        mainHandler.removeCallbacks(letPhoneRest)
        mainHandler.removeCallbacks(lookAgain)
        mediaCard?.hide()
        mediaCard = null
        if (!isTv) {
            keepManager?.setActivityForeground(false)
            if (keepListenersAttached) {
                keepListenersAttached = false
                keepManager?.removeKeptEventListener(keptEventListener)
                keepManager?.networkMonitor?.removeListener(onlineEventListener)
            }
        }
        unregisterPhoneReceivers()
        if (!isTv && ::playerView.isInitialized) {
            playerView.removeOnLayoutChangeListener(pipBoundsListener)
            playerView.videoSurfaceView?.removeOnLayoutChangeListener(pipBoundsListener)
        }
        if (::voiceController.isInitialized) {
            voiceController.onPageLeave()
        }
        appUpdater.release()
        bridge.release()
        doorScriptHandler?.let {
            try { it.remove() } catch (_: Exception) { /* ignore */ }
        }
        doorScriptHandler = null
        doorScriptOrigin = null
        try {
            webView.removeJavascriptInterface("CouchAndroid")
            webView.destroy()
        } catch (_: Exception) { /* ignore */ }
        super.onDestroy()
    }
}
