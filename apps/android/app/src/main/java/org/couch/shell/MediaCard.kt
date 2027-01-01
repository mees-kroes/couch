package org.couch.shell

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.ViewConfiguration

/**
 * The film as Android itself knows it: a card in the top bar with its name, picture and buttons, and play and pause on
 * earbuds, headphones, a watch or in the car. Phones and tablets only.
 *
 * It is there exactly as long as [MediaCardPolicy] says so. No service runs for it: there is no sound without a picture,
 * and Android lets media cards through without asking for permission.
 */
class MediaCard(
    private val context: Context,
    private val openApp: PendingIntent,
    private val pressLater: (FilmButton) -> PendingIntent,
    private val press: (FilmButton) -> Unit,
    private val goTo: (Long) -> Unit,
    private val fetchPicture: (String, (Bitmap?) -> Unit) -> Unit,
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val notifications = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
    private var session: MediaSession? = null
    private var shown: Shown? = null
    private var described: Described? = null
    private var pictureOf: String = ""
    private var picture: Bitmap? = null
    private var pressedAtMs: Long = 0L

    init {
        // One that stayed behind when Android closed the app in one go.
        notifications?.cancel(CARD_ID)
    }

    /** What the card says at this moment. It is only posted again when something of this changes. */
    private data class Shown(val words: FilmWords, val state: CardState, val canStep: Boolean, val hasPicture: Boolean)

    private data class Described(val words: FilmWords, val lengthMs: Long, val hasPicture: Boolean)

    fun show(words: FilmWords, moment: CardMoment) {
        if (moment.state == CardState.GONE) {
            hide()
            return
        }
        wantPicture(words.picture)
        val current = session ?: openSession().also { session = it }
        describe(current, words, moment.lengthMs)
        current.setPlaybackState(playbackState(moment))

        val next = Shown(words, moment.state, moment.lengthMs > 0L, picture != null)
        if (next == shown) return
        shown = next
        try {
            notifications?.notify(CARD_ID, card(current, next))
        } catch (_: RuntimeException) {
            // A phone that refuses the card still has the buttons on the earbuds.
        }
    }

    fun hide() {
        if (session == null && shown == null) return
        shown = null
        described = null
        notifications?.cancel(CARD_ID)
        session?.isActive = false
        session?.release()
        session = null
    }

    @Suppress("DEPRECATION")
    private fun openSession(): MediaSession {
        val opened = MediaSession(context, "Couch")
        // Always on since Android 8, asked for by hand before.
        opened.setFlags(MediaSession.FLAG_HANDLES_MEDIA_BUTTONS or MediaSession.FLAG_HANDLES_TRANSPORT_CONTROLS)
        opened.setSessionActivity(openApp)
        opened.setCallback(answers, mainHandler)
        opened.isActive = true
        return opened
    }

    private val answers = object : MediaSession.Callback() {
        override fun onPlay() = press(FilmButton.PLAY)

        override fun onPause() = press(FilmButton.PAUSE)

        override fun onStop() = press(FilmButton.PAUSE)

        override fun onSeekTo(pos: Long) = goTo(pos.coerceAtLeast(0L))

        override fun onRewind() = press(FilmButton.BACK)

        override fun onFastForward() = press(FilmButton.FORWARD)

        override fun onCustomAction(action: String, extras: Bundle?) {
            when (action) {
                STEP_BACK -> press(FilmButton.BACK)
                STEP_FORWARD -> press(FilmButton.FORWARD)
            }
        }

        override fun onMediaButtonEvent(mediaButtonIntent: Intent): Boolean {
            val event = keyIn(mediaButtonIntent)
            val isPress = event?.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0
            when (event?.keyCode) {
                KeyEvent.KEYCODE_MEDIA_NEXT, KeyEvent.KEYCODE_MEDIA_PREVIOUS -> {
                    if (isPress) MediaCardPolicy.buttonFor(event.keyCode)?.let(press)
                    return true
                }
                KeyEvent.KEYCODE_HEADSETHOOK, KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> {
                    // The one button on a wire: pressed twice means "next". Android then lets go of the first press.
                    val isTwice = isPress && event.eventTime - pressedAtMs < ViewConfiguration.getDoubleTapTimeout()
                    if (isPress) pressedAtMs = if (isTwice) 0L else event.eventTime
                    val isTaken = super.onMediaButtonEvent(mediaButtonIntent)
                    if (isTwice) press(FilmButton.FORWARD)
                    return isTaken
                }
                else -> return super.onMediaButtonEvent(mediaButtonIntent)
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun keyIn(intent: Intent): KeyEvent? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_KEY_EVENT, KeyEvent::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_KEY_EVENT)
        }

    private fun playbackState(moment: CardMoment): PlaybackState {
        val state = when (moment.state) {
            CardState.PLAYING -> PlaybackState.STATE_PLAYING
            CardState.PAUSED -> PlaybackState.STATE_PAUSED
            CardState.LOADING -> PlaybackState.STATE_BUFFERING
            CardState.GONE -> PlaybackState.STATE_NONE
        }
        var actions = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or
            PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP
        val builder = PlaybackState.Builder()
            .setState(state, moment.placeMs, if (moment.state == CardState.PLAYING) 1f else 0f)
        if (moment.lengthMs > 0L) {
            actions = actions or PlaybackState.ACTION_SEEK_TO or
                PlaybackState.ACTION_REWIND or PlaybackState.ACTION_FAST_FORWARD
            // Since Android 13 the buttons of the card come from here, left and right of the big one in this order.
            builder.addCustomAction(STEP_BACK, context.getString(R.string.pip_back_10), R.drawable.ic_pip_back_10)
            builder.addCustomAction(STEP_FORWARD, context.getString(R.string.pip_forward_10), R.drawable.ic_pip_forward_10)
        }
        return builder.setActions(actions).build()
    }

    private fun describe(current: MediaSession, words: FilmWords, lengthMs: Long) {
        val next = Described(words, lengthMs, picture != null)
        if (next == described) return
        described = next
        val about = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, words.title)
            .putString(MediaMetadata.METADATA_KEY_DISPLAY_TITLE, words.title)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, words.line)
            .putString(MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE, words.line)
            // Below zero means: it has no length, so no line is drawn.
            .putLong(MediaMetadata.METADATA_KEY_DURATION, if (lengthMs > 0L) lengthMs else -1L)
        picture?.let { about.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, it) }
        current.setMetadata(about.build())
    }

    @Suppress("DEPRECATION")
    private fun card(current: MediaSession, shows: Shown): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            makeChannel()
            Notification.Builder(context, CHANNEL)
        } else {
            Notification.Builder(context).setPriority(Notification.PRIORITY_LOW)
        }
        val isPaused = shows.state == CardState.PAUSED
        val middle = if (isPaused) {
            Triple(FilmButton.PLAY_OR_PAUSE, R.drawable.ic_pip_play, R.string.pip_play)
        } else {
            Triple(FilmButton.PLAY_OR_PAUSE, R.drawable.ic_pip_pause, R.string.pip_pause)
        }
        // Android 12 and older take the buttons from here.
        val buttons = if (shows.canStep) {
            listOf(
                Triple(FilmButton.BACK, R.drawable.ic_pip_back_10, R.string.pip_back_10),
                middle,
                Triple(FilmButton.FORWARD, R.drawable.ic_pip_forward_10, R.string.pip_forward_10),
            )
        } else {
            listOf(middle)
        }
        for ((button, icon, label) in buttons) {
            builder.addAction(
                Notification.Action.Builder(
                    Icon.createWithResource(context, icon),
                    context.getString(label),
                    pressLater(button),
                ).build(),
            )
        }
        return builder
            .setSmallIcon(R.drawable.ic_card)
            .setContentTitle(shows.words.title)
            .setContentText(shows.words.line)
            .setLargeIcon(picture)
            .setContentIntent(openApp)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setShowWhen(false)
            .setOnlyAlertOnce(true)
            .setOngoing(!isPaused)
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(current.sessionToken)
                    .setShowActionsInCompactView(*buttons.indices.toList().toIntArray()),
            )
            .build()
    }

    private fun makeChannel() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val channel = NotificationChannel(
            CHANNEL,
            context.getString(R.string.card_channel),
            NotificationManager.IMPORTANCE_LOW,
        )
        channel.setShowBadge(false)
        notifications?.createNotificationChannel(channel)
    }

    /** The picture comes a moment later than the card, and stays for the next time the same film is shown. */
    private fun wantPicture(address: String) {
        if (address == pictureOf) return
        pictureOf = address
        picture = null
        if (address.isEmpty()) return
        fetchPicture(address) { fetched ->
            if (fetched == null || pictureOf != address) return@fetchPicture
            picture = fetched
            onPicture()
        }
    }

    /** Set by the screen: draws the card again now that its picture is there. */
    var onPicture: () -> Unit = {}

    private companion object {
        const val CHANNEL = "film"
        const val CARD_ID = 41
        const val STEP_BACK = "step_back"
        const val STEP_FORWARD = "step_forward"
    }
}
