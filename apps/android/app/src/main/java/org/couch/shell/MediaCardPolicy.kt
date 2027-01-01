package org.couch.shell

import android.view.KeyEvent

/** What the page tells of the film, for the card Android shows of it. */
data class FilmWords(
    val title: String,
    /** The second line: which episode it is, or what is on now. Can be empty. */
    val line: String,
    /** Where a wide picture of it is. Can be empty. */
    val picture: String,
)

enum class CardState { GONE, LOADING, PLAYING, PAUSED }

/** Where the film is at this moment, for the line in the card. */
data class CardMoment(
    val state: CardState,
    val placeMs: Long,
    /** 0 when it is not known, and for live TV. */
    val lengthMs: Long,
)

enum class FilmButton { PLAY, PAUSE, PLAY_OR_PAUSE, BACK, FORWARD }

/**
 * When a film counts as media for Android: the card in the top bar and the buttons on earbuds.
 * Kept free of Android calls so every branch is verified by JVM unit tests.
 */
object MediaCardPolicy {

    /**
     * There is a card exactly as long as a film is on the screen, big or in the small window: sound never goes on without
     * its picture, so a card for a film that nobody can see would have buttons that do nothing.
     */
    @JvmOverloads
    fun stateOf(
        isTv: Boolean,
        isOnScreen: Boolean,
        hasFilm: Boolean,
        playback: PlaybackKind,
        isWaiting: Boolean,
        isTrailer: Boolean = false,
    ): CardState = when {
        isTv || !isOnScreen || !hasFilm || isTrailer -> CardState.GONE
        playback == PlaybackKind.TRAILER || playback == PlaybackKind.ENDED || playback == PlaybackKind.ERROR -> CardState.GONE
        playback == PlaybackKind.PAUSED -> CardState.PAUSED
        playback == PlaybackKind.NONE || isWaiting -> CardState.LOADING
        else -> CardState.PLAYING
    }

    /** Earbuds only know songs: "next" and "previous" are ten seconds here. */
    fun buttonFor(keyCode: Int): FilmButton? = when (keyCode) {
        KeyEvent.KEYCODE_MEDIA_PLAY -> FilmButton.PLAY
        KeyEvent.KEYCODE_MEDIA_PAUSE, KeyEvent.KEYCODE_MEDIA_STOP -> FilmButton.PAUSE
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> FilmButton.PLAY_OR_PAUSE
        KeyEvent.KEYCODE_MEDIA_REWIND, KeyEvent.KEYCODE_MEDIA_PREVIOUS -> FilmButton.BACK
        KeyEvent.KEYCODE_MEDIA_FAST_FORWARD, KeyEvent.KEYCODE_MEDIA_NEXT -> FilmButton.FORWARD
        else -> null
    }

    /** How many times smaller a picture has to be read so that it is not much wider than the card needs. */
    fun pictureSample(widthPx: Int, wantedPx: Int): Int {
        var sample = 1
        while (widthPx / (sample * 2) >= wantedPx) sample *= 2
        return sample
    }
}
