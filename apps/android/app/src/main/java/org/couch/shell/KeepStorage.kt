package org.couch.shell

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.os.StatFs
import android.provider.MediaStore
import java.io.Closeable
import java.io.File
import java.io.FileNotFoundException
import java.io.FileOutputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.channels.FileChannel

/**
 * Storage layer for kept films and their local `/kept/<name>` assets.
 *
 * - Android 10+ (API 29+): MediaStore `Movies/Couch` with `IS_PENDING = 1` until verified whole.
 * - Android 7-9 (API 24-28): app-private external movies folder `.../Movies/Couch` (`.part` until verified whole).
 * - Writes through a single open `"rw"` file handle at exact piece offsets, flushed after each piece.
 */
class KeepStorage(context: Context) {

    private val appCtx = context.applicationContext

    val keptDir: File = File(appCtx.filesDir, "kept")
    val keptJsonFile: File = File(keptDir, "kept.json")
    val assetsDir: File = File(keptDir, "assets")

    class VideoWriteHandle private constructor(
        private val channel: FileChannel,
        private val closeables: List<Closeable>,
    ) : Closeable {
        fun size(): Long = channel.size()

        fun writeAt(offset: Long, data: ByteArray, length: Int) {
            val buf = ByteBuffer.wrap(data, 0, length)
            var pos = offset
            while (buf.hasRemaining()) {
                val n = channel.write(buf, pos)
                if (n <= 0) throw java.io.IOException("Short write to video file")
                pos += n.toLong()
            }
        }

        fun flushPiece(includeMeta: Boolean = false) {
            channel.force(includeMeta)
        }

        fun truncate(newSize: Long) {
            channel.truncate(newSize)
        }

        override fun close() {
            for (c in closeables) {
                try {
                    c.close()
                } catch (_: Exception) { /* ignore */ }
            }
        }

        companion object {
            fun fromPfd(pfd: ParcelFileDescriptor): VideoWriteHandle {
                val fos = FileOutputStream(pfd.fileDescriptor)
                return VideoWriteHandle(fos.channel, listOf(fos, pfd))
            }

            fun fromFile(file: File): VideoWriteHandle {
                val raf = RandomAccessFile(file, "rw")
                return VideoWriteHandle(raf.channel, listOf(raf))
            }
        }
    }

    private fun legacyMoviesDir(): File {
        val base = appCtx.getExternalFilesDir(Environment.DIRECTORY_MOVIES)
            ?: File(appCtx.filesDir, "kept_movies")
        return File(base, "Couch")
    }

    /** Free bytes available on the storage volume where kept videos are written. */
    fun availableBytes(): Long {
        return try {
            val path = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                Environment.getExternalStorageDirectory().path
            } else {
                val dir = legacyMoviesDir()
                if (!dir.exists()) dir.mkdirs()
                dir.path
            }
            StatFs(path).availableBytes
        } catch (_: Exception) {
            try {
                StatFs(appCtx.filesDir.path).availableBytes
            } catch (_: Exception) {
                0L
            }
        }
    }

    /** Creates the pending destination in MediaStore `Movies/Couch` (API 29+) or app movies folder (API < 29). */
    fun createPendingVideo(displayName: String, mimeType: String): String? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return try {
                val values = ContentValues().apply {
                    put(MediaStore.Video.Media.DISPLAY_NAME, displayName)
                    put(MediaStore.Video.Media.MIME_TYPE, mimeType)
                    put(MediaStore.Video.Media.RELATIVE_PATH, "${Environment.DIRECTORY_MOVIES}/Couch")
                    put(MediaStore.Video.Media.IS_PENDING, 1)
                }
                val collection = MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
                appCtx.contentResolver.insert(collection, values)?.toString()
            } catch (_: Exception) {
                null
            }
        }

        return try {
            val dir = legacyMoviesDir()
            if (!dir.exists() && !dir.mkdirs()) return null
            val target = uniqueFile(dir, "$displayName.part")
            if (!target.exists() && !target.createNewFile()) return null
            Uri.fromFile(target).toString()
        } catch (_: Exception) {
            null
        }
    }

    /** Opens an existing pending video URI in `"rw"` mode without truncating. */
    fun openVideoForWrite(mediaUri: String): VideoWriteHandle? {
        return try {
            val uri = Uri.parse(mediaUri)
            when (uri.scheme) {
                "content" -> {
                    val pfd = appCtx.contentResolver.openFileDescriptor(uri, "rw") ?: return null
                    VideoWriteHandle.fromPfd(pfd)
                }
                "file" -> {
                    val path = uri.path ?: return null
                    val file = File(path)
                    if (!file.exists()) return null
                    VideoWriteHandle.fromFile(file)
                }
                else -> null
            }
        } catch (_: Exception) {
            null
        }
    }

    /**
     * Checks exact file length and marks the file complete (`IS_PENDING = 0` on API 29+,
     * or atomic `.part` removal on API < 29). Returns the final playable URI, or null on mismatch.
     */
    fun finalizeVideo(mediaUri: String, expectedBytes: Long): String? {
        if (expectedBytes <= 0L) return null
        val uri = try { Uri.parse(mediaUri) } catch (_: Exception) { return null }
        if (uri.scheme == "content" && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return try {
                val statLen = appCtx.contentResolver.openFileDescriptor(uri, "r")?.use { it.statSize }
                if (!KeepPlan.isFinalizedLengthValid(statLen, expectedBytes)) {
                    return null
                }
                val values = ContentValues().apply {
                    put(MediaStore.Video.Media.IS_PENDING, 0)
                    put(MediaStore.Video.Media.SIZE, expectedBytes)
                }
                val updated = appCtx.contentResolver.update(uri, values, null, null)
                if (updated <= 0) return null
                mediaUri
            } catch (_: Exception) {
                null
            }
        }

        if (uri.scheme == "file") {
            return try {
                val path = uri.path ?: return null
                val partFile = File(path)
                if (!partFile.isFile || partFile.length() != expectedBytes) return null
                if (!partFile.name.endsWith(".part")) return mediaUri
                val finalName = partFile.name.removeSuffix(".part")
                val dest = uniqueFile(partFile.parentFile ?: legacyMoviesDir(), finalName)
                if (!partFile.renameTo(dest)) return null
                Uri.fromFile(dest).toString()
            } catch (_: Exception) {
                null
            }
        }
        return null
    }

    fun isExternalStorageMounted(): Boolean = try {
        Environment.getExternalStorageState() == Environment.MEDIA_MOUNTED
    } catch (_: Exception) {
        false
    }

    /**
     * Checks whether the backing video file is `PRESENT`, confirmed `MISSING`, or transiently `UNAVAILABLE`.
     * Only `MISSING` may ever remove an item from the kept list.
     */
    fun videoPresence(mediaUri: String?, isDone: Boolean): VideoPresence {
        if (mediaUri.isNullOrBlank()) return VideoPresence.MISSING
        val uri = try { Uri.parse(mediaUri) } catch (_: Exception) { return VideoPresence.MISSING }
        return when (uri.scheme) {
            "file" -> {
                val path = uri.path ?: return VideoPresence.MISSING
                val file = File(path)
                val isInternal = file.absolutePath.startsWith(appCtx.filesDir.absolutePath)
                if (!isInternal && !isExternalStorageMounted()) return VideoPresence.UNAVAILABLE
                if (file.isFile && (!isDone || file.length() > 0L)) {
                    VideoPresence.PRESENT
                } else {
                    VideoPresence.MISSING
                }
            }
            "content" -> checkMediaStorePresence(uri, isDone)
            else -> VideoPresence.MISSING
        }
    }

    private fun checkMediaStorePresence(uri: Uri, isDone: Boolean): VideoPresence {
        val mounted = isExternalStorageMounted()
        if (!mounted) return VideoPresence.UNAVAILABLE

        var cursorAvailable = true
        var hasRow = true
        var isPending = false
        var isTrashed = false
        var pfdAvailable = false
        var statSize = -1L
        var fileNotFound = false
        var ioOrRemoteError = false

        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val cols = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    arrayOf(
                        MediaStore.MediaColumns._ID,
                        MediaStore.MediaColumns.IS_PENDING,
                        MediaStore.MediaColumns.IS_TRASHED,
                    )
                } else {
                    arrayOf(
                        MediaStore.MediaColumns._ID,
                        MediaStore.MediaColumns.IS_PENDING,
                    )
                }
                val cursor = appCtx.contentResolver.query(uri, cols, null, null, null)
                if (cursor == null) {
                    cursorAvailable = false
                } else {
                    cursor.use { c ->
                        hasRow = c.moveToFirst()
                        if (hasRow) {
                            isPending = c.getInt(1) != 0
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                                isTrashed = c.getInt(2) != 0
                            }
                        }
                    }
                }
            }
            if (cursorAvailable && hasRow && (!isDone || !isPending) && !isTrashed) {
                val pfd = appCtx.contentResolver.openFileDescriptor(uri, "r")
                if (pfd != null) {
                    pfdAvailable = true
                    pfd.use { statSize = it.statSize }
                }
            }
        } catch (_: FileNotFoundException) {
            fileNotFound = true
        } catch (_: Exception) {
            ioOrRemoteError = true
        }

        return KeepPlan.classifyMediaStorePresence(
            storageMounted = mounted,
            cursorAvailable = cursorAvailable,
            hasRow = hasRow,
            isDone = isDone,
            isPending = isPending,
            isTrashed = isTrashed,
            pfdAvailable = pfdAvailable,
            statSize = statSize,
            fileNotFound = fileNotFound,
            ioOrRemoteError = ioOrRemoteError,
        )
    }

    /** Deletes a kept video (partial or finished) from MediaStore or the app's own folder. */
    fun deleteVideo(mediaUri: String?) {
        if (mediaUri.isNullOrBlank()) return
        try {
            val uri = Uri.parse(mediaUri)
            when (uri.scheme) {
                "content" -> appCtx.contentResolver.delete(uri, null, null)
                "file" -> uri.path?.let { File(it).delete() }
            }
        } catch (_: Exception) {
            // Already removed (e.g. deleted from Gallery).
        }
    }

    fun assetFile(name: String): File? {
        if (!KeepPlan.isValidKeptName(name)) return null
        return File(assetsDir, name)
    }

    fun writeAssetAtomically(name: String, bytes: ByteArray): Boolean {
        val target = assetFile(name) ?: return false
        return try {
            if (!assetsDir.exists()) assetsDir.mkdirs()
            val tmp = File(assetsDir, "$name.tmp")
            FileOutputStream(tmp).use { fos ->
                fos.write(bytes)
                fos.flush()
            }
            if (!tmp.renameTo(target)) {
                target.delete()
                if (!tmp.renameTo(target)) {
                    tmp.delete()
                    return false
                }
            }
            true
        } catch (_: Exception) {
            false
        }
    }

    fun deleteAssets(names: Collection<String>) {
        for (name in names) {
            try {
                assetFile(name)?.delete()
            } catch (_: Exception) { /* ignore */ }
        }
    }

    private fun uniqueFile(dir: File, desiredName: String): File {
        val first = File(dir, desiredName)
        if (!first.exists()) return first
        val dot = desiredName.lastIndexOf('.')
        val stem = if (dot > 0) desiredName.substring(0, dot) else desiredName
        val suffix = if (dot > 0) desiredName.substring(dot) else ""
        for (i in 2..999) {
            val candidate = File(dir, "$stem ($i)$suffix")
            if (!candidate.exists()) return candidate
        }
        return File(dir, "$stem-${System.currentTimeMillis()}$suffix")
    }
}
