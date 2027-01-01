package org.couch.shell

/**
 * Notices a film that says it plays while its place does not move.
 *
 * Seen once, after many quick presses in the small window: the sound had been put on hold underneath, and the clock of a
 * film runs on its sound. Every further press did nothing. So the app helps by itself: first a small step back, then the
 * same file opened again at the same place, and after that it says that the film is broken so the page takes another one.
 *
 * Kept free of Android so every branch is verified by JVM unit tests.
 */
class StillWatch(private val stillMs: Long) {

    enum class Help { NONE, STEP_BACK, OPEN_AGAIN, GIVE_UP }

    private var lastPlaceMs: Long = NOWHERE
    private var stillSinceMs: Long = 0L
    private var looks: Int = 0
    private var helps: Int = 0
    private var helpedAtMs: Long = 0L
    private var stuckPlaceMs: Long = NOWHERE

    /** True from when this watch tripped until the film moves on from that place again. */
    val isStandingStill: Boolean
        get() = stuckPlaceMs != NOWHERE

    /** Another film. */
    fun startOver() {
        helps = 0
        goesOn()
    }

    /** It plays from here on: what it did before does not count. */
    fun goesOn() {
        stuckPlaceMs = NOWHERE
        resetLook()
    }

    private fun resetLook() {
        lastPlaceMs = NOWHERE
        looks = 0
    }

    /** Called again and again while the film says it plays. */
    fun look(nowMs: Long, placeMs: Long): Help {
        if (placeMs != lastPlaceMs) {
            if (stuckPlaceMs != NOWHERE && placeMs != stuckPlaceMs) {
                stuckPlaceMs = NOWHERE
            }
            lastPlaceMs = placeMs
            stillSinceMs = nowMs
            looks = 0
            if (helps > 0 && nowMs - helpedAtMs >= WELL_AGAIN_MS) helps = 0
            return Help.NONE
        }
        looks++
        // The number of looks as well: a phone that was busy for a while has looked only once.
        if (looks < MIN_LOOKS || nowMs - stillSinceMs < stillMs) return Help.NONE
        helps++
        helpedAtMs = nowMs
        stuckPlaceMs = placeMs
        resetLook()
        return when (helps) {
            1 -> Help.STEP_BACK
            2 -> Help.OPEN_AGAIN
            else -> Help.GIVE_UP
        }
    }

    companion object {
        /** Bluetooth sound needs a moment before the first of it is heard, so this must not be short. */
        const val PHONE_STILL_MS = 4_000L

        /** An amplifier behind a TV that changes to another kind of sound can take a few seconds. */
        const val TV_STILL_MS = 8_000L

        const val WELL_AGAIN_MS = 60_000L
        private const val MIN_LOOKS = 8
        private const val NOWHERE = Long.MIN_VALUE
    }
}
