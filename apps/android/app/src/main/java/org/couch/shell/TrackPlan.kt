package org.couch.shell

enum class TrackKind { AUDIO, TEXT, OTHER }

data class TrackGroupInfo(
    val kind: TrackKind,
    val supported: List<Boolean>,
)

data class TrackEntry(
    val kind: TrackKind,
    val groupIndex: Int,
    val trackIndex: Int,
    val index: Int,
) {
    val id: String get() = "$groupIndex:$trackIndex"
}

/**
 * Track numbering and selection shared by emitTracks and selectTrack.
 * Kept free of Android and Media3 imports so plain JVM tests can check it directly.
 */
object TrackPlan {
    private data class Numbered(
        val entry: TrackEntry,
        val supported: Boolean,
    )

    private fun numbered(groups: List<TrackGroupInfo>, kind: TrackKind): List<Numbered> {
        if (kind == TrackKind.OTHER) return emptyList()
        val out = ArrayList<Numbered>()
        var runningIndex = 0
        groups.forEachIndexed { groupIndex, group ->
            if (group.kind != kind) return@forEachIndexed
            group.supported.forEachIndexed { trackIndex, isSupported ->
                out.add(Numbered(TrackEntry(kind, groupIndex, trackIndex, runningIndex), isSupported))
                runningIndex++
            }
        }
        return out
    }

    /**
     * Tracks offered to the page for one kind.
     * Unsupported text tracks are left out, while the remaining ones keep their running index
     * so the page can still match them against the server's list. Audio tracks are all kept.
     */
    fun list(groups: List<TrackGroupInfo>, kind: TrackKind): List<TrackEntry> =
        numbered(groups, kind)
            .filter { kind != TrackKind.TEXT || it.supported }
            .map { it.entry }

    /**
     * Resolves an id ("<group>:<track>") or running index to a supported track of the given kind, or null.
     * Forcing an unsupported track in Media3 stops playback, so unsupported tracks always return null.
     */
    fun choose(groups: List<TrackGroupInfo>, kind: TrackKind, idOrIndex: String?): TrackEntry? {
        val trimmed = idOrIndex?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        val all = numbered(groups, kind)
        val match = if (':' in trimmed) {
            val parts = trimmed.split(':')
            if (parts.size != 2) return null
            val groupIndex = parts[0].toIntOrNull() ?: return null
            val trackIndex = parts[1].toIntOrNull() ?: return null
            all.firstOrNull { it.entry.groupIndex == groupIndex && it.entry.trackIndex == trackIndex }
        } else {
            val index = trimmed.toIntOrNull() ?: return null
            if (index < 0) return null
            all.getOrNull(index)
        }
        if (match == null || !match.supported) return null
        return match.entry
    }
}
