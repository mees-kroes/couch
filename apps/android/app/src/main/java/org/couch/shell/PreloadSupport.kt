package org.couch.shell

import android.content.Context
import android.net.Uri
import android.util.Log
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.StreamKey
import androidx.media3.common.util.Consumer
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.TransferListener
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.LoadingInfo
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import androidx.media3.exoplayer.source.MediaPeriod
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.exoplayer.source.SampleStream
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.source.WrappingMediaSource
import androidx.media3.exoplayer.source.preload.PreloadMediaSource
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.upstream.Allocation
import androidx.media3.exoplayer.upstream.Allocator
import androidx.media3.extractor.ExtractorsFactory
import androidx.media3.extractor.text.CuesWithTiming
import androidx.media3.extractor.text.DefaultSubtitleParserFactory
import androidx.media3.extractor.text.SubtitleExtractor
import androidx.media3.extractor.text.SubtitleParser
import java.io.IOException
import java.util.concurrent.atomic.AtomicInteger

/** What a switch does, step by step, only in a test build. Never an address: those are secret. */
internal inline fun swapLog(text: () -> String?) {
    if (BuildConfig.DEBUG) text()?.let { Log.d("CouchSwap", it) }
}

/** What the decoders do around a switch, for the same log. */
@OptIn(UnstableApi::class)
internal class SwitchWatch : AnalyticsListener {
    override fun onVideoDecoderInitialized(
        eventTime: AnalyticsListener.EventTime,
        decoderName: String,
        initializedTimestampMs: Long,
        initializationDurationMs: Long,
    ) = swapLog { "video decoder made in $initializationDurationMs ms" }

    override fun onAudioDecoderInitialized(
        eventTime: AnalyticsListener.EventTime,
        decoderName: String,
        initializedTimestampMs: Long,
        initializationDurationMs: Long,
    ) = swapLog { "audio decoder made in $initializationDurationMs ms" }

    override fun onVideoInputFormatChanged(
        eventTime: AnalyticsListener.EventTime,
        format: Format,
        decoderReuseEvaluation: DecoderReuseEvaluation?,
    ) = swapLog { "picture ${format.width}x${format.height} ${format.codecs}, decoder reuse ${decoderReuseEvaluation?.result}" }

    override fun onLoadStarted(
        eventTime: AnalyticsListener.EventTime,
        loadEventInfo: LoadEventInfo,
        mediaLoadData: MediaLoadData,
    ) = swapLog { "player loads from byte ${loadEventInfo.dataSpec.position}" }

    override fun onIsLoadingChanged(eventTime: AnalyticsListener.EventTime, isLoading: Boolean) =
        swapLog { "player is loading: $isLoading" }

    override fun onAudioPositionAdvancing(eventTime: AnalyticsListener.EventTime, playoutStartSystemTimeMs: Long) =
        swapLog { "sound runs" }
}

/**
 * Delegates every buffer allocation to ExoPlayer's shared Allocator while counting the bytes
 * held by one PreloadMediaSource, so warm memory limits stay exact without a second buffer pool.
 */
@OptIn(UnstableApi::class)
internal class CountingAllocator(
    private val delegate: Allocator,
) : Allocator {
    private val allocatedBlocks = AtomicInteger(0)

    fun ownBytesAllocated(): Long =
        allocatedBlocks.get().coerceAtLeast(0).toLong() * delegate.individualAllocationLength.toLong()

    override fun allocate(): Allocation {
        allocatedBlocks.incrementAndGet()
        return delegate.allocate()
    }

    override fun release(allocation: Allocation) {
        allocatedBlocks.decrementAndGet()
        delegate.release(allocation)
    }

    override fun release(allocationNode: Allocator.AllocationNode) {
        var count = 0
        var node: Allocator.AllocationNode? = allocationNode
        while (node != null) {
            count++
            node = node.next()
        }
        if (count > 0) allocatedBlocks.addAndGet(-count)
        delegate.release(allocationNode)
    }

    override fun trim() {
        delegate.trim()
    }

    override fun getTotalBytesAllocated(): Int = delegate.totalBytesAllocated

    override fun getIndividualAllocationLength(): Int = delegate.individualAllocationLength
}

/**
 * Wraps the child MediaSource inside PreloadMediaSource solely to expose the active MediaPeriod
 * on the playback looper so `onTracksSelected` can immediately see bytes already buffered (or EOF
 * on tiny clips that finish loading during `prepare()` before `continueLoading()` ever runs).
 */
@OptIn(UnstableApi::class)
internal class InspectableMediaSource(
    child: MediaSource,
) : WrappingMediaSource(child) {
    var currentPeriod: MediaPeriod? = null
        private set

    override fun createPeriod(
        id: MediaSource.MediaPeriodId,
        allocator: Allocator,
        startPositionUs: Long,
    ): MediaPeriod {
        val period = super.createPeriod(id, allocator, startPositionUs)
        currentPeriod = period
        return period
    }

    override fun releasePeriod(mediaPeriod: MediaPeriod) {
        if (currentPeriod === mediaPeriod) currentPeriod = null
        super.releasePeriod(mediaPeriod)
    }
}

/**
 * Media3 1.5.1's PreloadMediaSource keys its preloaded MediaPeriod by exact `startPositionUs`
 * and drops the entire preloaded buffer if the player opens a few seconds later (the normal case
 * after `warm()` while playback moves on).
 *
 * When taking over at a position already inside the preloaded buffer (`positionUs > preloadedStartUs`),
 * this thin wrapper claims the warm period at `preloadedStartUs`, reuses its selected SampleStreams
 * without resetting them, and seeks in memory to `positionUs` before the first frame is decoded.
 */
@OptIn(UnstableApi::class)
internal class PreloadedSourceAdapter(
    private val preloadSource: PreloadMediaSource,
    private val preloadedStartUs: Long,
) : WrappingMediaSource(preloadSource) {
    private var consumed = false

    override fun createPeriod(
        id: MediaSource.MediaPeriodId,
        allocator: Allocator,
        startPositionUs: Long,
    ): MediaPeriod {
        if (!consumed && startPositionUs > preloadedStartUs) {
            consumed = true
            val warmPeriod = preloadSource.createPeriod(id, allocator, preloadedStartUs)
            return SeekingStartMediaPeriod(warmPeriod, preloadedStartUs)
        }
        consumed = true
        return preloadSource.createPeriod(id, allocator, startPositionUs)
    }

    override fun releasePeriod(mediaPeriod: MediaPeriod) {
        val target = if (mediaPeriod is SeekingStartMediaPeriod) mediaPeriod.inner else mediaPeriod
        preloadSource.releasePeriod(target)
    }

    private class SeekingStartMediaPeriod(
        val inner: MediaPeriod,
        private val preloadedStartUs: Long,
    ) : MediaPeriod {
        private var initialSelectDone = false

        override fun prepare(callback: MediaPeriod.Callback, positionUs: Long) {
            inner.prepare(
                object : MediaPeriod.Callback {
                    override fun onPrepared(mediaPeriod: MediaPeriod) {
                        callback.onPrepared(this@SeekingStartMediaPeriod)
                    }

                    override fun onContinueLoadingRequested(source: MediaPeriod) {
                        callback.onContinueLoadingRequested(this@SeekingStartMediaPeriod)
                    }
                },
                preloadedStartUs,
            )
        }

        override fun maybeThrowPrepareError() = inner.maybeThrowPrepareError()

        override fun getTrackGroups(): TrackGroupArray = inner.trackGroups

        override fun getStreamKeys(trackSelections: MutableList<ExoTrackSelection>): MutableList<StreamKey> =
            inner.getStreamKeys(trackSelections)

        override fun selectTracks(
            selections: Array<out ExoTrackSelection?>,
            mayRetainStreamFlags: BooleanArray,
            streams: Array<out SampleStream?>,
            streamResetFlags: BooleanArray,
            positionUs: Long,
        ): Long {
            if (!initialSelectDone) {
                initialSelectDone = true
                val selectedUs = inner.selectTracks(
                    selections,
                    mayRetainStreamFlags,
                    streams,
                    streamResetFlags,
                    preloadedStartUs,
                )
                if (positionUs != selectedUs) {
                    val seekedUs = inner.seekToUs(positionUs)
                    for (i in streams.indices) {
                        if (streams[i] != null) streamResetFlags[i] = true
                    }
                    return seekedUs
                }
                return selectedUs
            }
            return inner.selectTracks(selections, mayRetainStreamFlags, streams, streamResetFlags, positionUs)
        }

        override fun discardBuffer(positionUs: Long, toKeyframe: Boolean) = inner.discardBuffer(positionUs, toKeyframe)

        override fun readDiscontinuity(): Long = inner.readDiscontinuity()

        override fun seekToUs(positionUs: Long): Long = inner.seekToUs(positionUs)

        override fun getAdjustedSeekPositionUs(positionUs: Long, seekParameters: SeekParameters): Long =
            inner.getAdjustedSeekPositionUs(positionUs, seekParameters)

        override fun getBufferedPositionUs(): Long = inner.bufferedPositionUs

        override fun getNextLoadPositionUs(): Long = inner.nextLoadPositionUs

        override fun continueLoading(loadingInfo: LoadingInfo): Boolean = inner.continueLoading(loadingInfo)

        override fun isLoading(): Boolean = inner.isLoading

        override fun reevaluateBuffer(positionUs: Long) = inner.reevaluateBuffer(positionUs)
    }
}

/**
 * Media3 reads `LoadControl.getBackBufferDurationUs` once when ExoPlayer is built. When a heavier
 * version takes over or reuses a warm source on the same player, retaining the old lighter stretch
 * would fill the buffer and hit Media3's 0.5 s valve over and over (repeated hiccups rather than
 * freezing for good). This wrapper pushes normal `discardBuffer` calls forward to [wantedBehindMs].
 */
@OptIn(UnstableApi::class)
internal class ShorterBackBufferSource(
    child: MediaSource,
    private val builtBehindMs: Int,
    private val wantedBehindMs: Int,
) : WrappingMediaSource(child) {
    override fun createPeriod(
        id: MediaSource.MediaPeriodId,
        allocator: Allocator,
        startPositionUs: Long,
    ): MediaPeriod = ShorterBackBufferPeriod(
        super.createPeriod(id, allocator, startPositionUs),
        builtBehindMs,
        wantedBehindMs,
    )

    override fun releasePeriod(mediaPeriod: MediaPeriod) {
        val target = if (mediaPeriod is ShorterBackBufferPeriod) mediaPeriod.inner else mediaPeriod
        super.releasePeriod(target)
    }

    private class ShorterBackBufferPeriod(
        val inner: MediaPeriod,
        private val builtBehindMs: Int,
        private val wantedBehindMs: Int,
    ) : MediaPeriod {
        override fun prepare(callback: MediaPeriod.Callback, positionUs: Long) {
            inner.prepare(
                object : MediaPeriod.Callback {
                    override fun onPrepared(mediaPeriod: MediaPeriod) {
                        callback.onPrepared(this@ShorterBackBufferPeriod)
                    }

                    override fun onContinueLoadingRequested(source: MediaPeriod) {
                        callback.onContinueLoadingRequested(this@ShorterBackBufferPeriod)
                    }
                },
                positionUs,
            )
        }

        override fun maybeThrowPrepareError() = inner.maybeThrowPrepareError()

        override fun getTrackGroups(): TrackGroupArray = inner.trackGroups

        override fun getStreamKeys(trackSelections: MutableList<ExoTrackSelection>): MutableList<StreamKey> =
            inner.getStreamKeys(trackSelections)

        override fun selectTracks(
            selections: Array<out ExoTrackSelection?>,
            mayRetainStreamFlags: BooleanArray,
            streams: Array<out SampleStream?>,
            streamResetFlags: BooleanArray,
            positionUs: Long,
        ): Long = inner.selectTracks(selections, mayRetainStreamFlags, streams, streamResetFlags, positionUs)

        override fun discardBuffer(positionUs: Long, toKeyframe: Boolean) {
            inner.discardBuffer(
                PlayPlan.discardToUs(positionUs, toKeyframe, builtBehindMs, wantedBehindMs),
                toKeyframe,
            )
        }

        override fun readDiscontinuity(): Long = inner.readDiscontinuity()

        override fun seekToUs(positionUs: Long): Long = inner.seekToUs(positionUs)

        override fun getAdjustedSeekPositionUs(positionUs: Long, seekParameters: SeekParameters): Long =
            inner.getAdjustedSeekPositionUs(positionUs, seekParameters)

        override fun getBufferedPositionUs(): Long = inner.bufferedPositionUs

        override fun getNextLoadPositionUs(): Long = inner.nextLoadPositionUs

        override fun continueLoading(loadingInfo: LoadingInfo): Boolean = inner.continueLoading(loadingInfo)

        override fun isLoading(): Boolean = inner.isLoading

        override fun reevaluateBuffer(positionUs: Long) = inner.reevaluateBuffer(positionUs)
    }
}

/**
 * Turns network errors on an external subtitle sidecar into an empty 0-byte file so a broken
 * subtitle address never fails the film when merged onto a preloaded video source.
 */
@OptIn(UnstableApi::class)
internal class ResilientSubtitleDataSource(
    private val delegate: DataSource,
) : DataSource {
    private var failed = false
    private var lastUri: Uri? = null

    override fun addTransferListener(transferListener: TransferListener) {
        delegate.addTransferListener(transferListener)
    }

    override fun open(dataSpec: DataSpec): Long {
        failed = false
        lastUri = dataSpec.uri
        return try {
            delegate.open(dataSpec)
        } catch (_: IOException) {
            failed = true
            0L
        }
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (failed) return C.RESULT_END_OF_INPUT
        return try {
            delegate.read(buffer, offset, length)
        } catch (_: IOException) {
            failed = true
            C.RESULT_END_OF_INPUT
        }
    }

    override fun getUri(): Uri? = delegate.uri ?: lastUri

    override fun getResponseHeaders(): MutableMap<String, MutableList<String>> =
        if (failed) mutableMapOf() else delegate.responseHeaders

    override fun close() {
        try {
            delegate.close()
        } catch (_: IOException) {
            // Ignore close errors on failed sidecar subtitle fetches.
        }
    }
}

/**
 * Builds a Media3 1.5.1 native-cues external subtitle source (SubtitleExtractor -> APPLICATION_MEDIA3_CUES)
 * that can be merged onto a preloaded video source without needing TextRenderer legacy decoding.
 */
@OptIn(UnstableApi::class)
internal fun buildSubtitleMediaSource(
    context: Context,
    subtitleUrl: String,
    mimeType: String,
): MediaSource {
    val format = Format.Builder()
        .setSampleMimeType(mimeType)
        .setSelectionFlags(C.SELECTION_FLAG_DEFAULT)
        .build()
    val parserFactory = DefaultSubtitleParserFactory()
    val extractorsFactory = ExtractorsFactory {
        if (parserFactory.supportsFormat(format)) {
            val delegate = parserFactory.create(format)
            val safeParser = object : SubtitleParser by delegate {
                override fun parse(
                    data: ByteArray,
                    offset: Int,
                    length: Int,
                    outputOptions: SubtitleParser.OutputOptions,
                    output: Consumer<CuesWithTiming>,
                ) {
                    if (length <= 0) return
                    try {
                        delegate.parse(data, offset, length, outputOptions, output)
                    } catch (_: Exception) {
                        // A malformed subtitle file must not fail playback.
                    }
                }
            }
            arrayOf(SubtitleExtractor(safeParser, format))
        } else {
            emptyArray()
        }
    }
    val baseDataFactory = DefaultDataSource.Factory(context)
    val resilientDataFactory = DataSource.Factory { ResilientSubtitleDataSource(baseDataFactory.createDataSource()) }
    return ProgressiveMediaSource.Factory(resilientDataFactory, extractorsFactory)
        .createMediaSource(MediaItem.fromUri(Uri.parse(subtitleUrl)))
}
