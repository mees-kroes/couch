package org.couch.shell

import android.content.Context
import android.os.Handler
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector

/**
 * The renderers of Media3 with one thing left out: since Android 15 it lets the device match the loudness of AAC sound.
 * Android files a decoder under whether it mixes channels down, and that only shows once the decoder runs. With six
 * channels on two speakers it no longer finds the decoder when that is let go (at a jump, a stop, another version),
 * throws "Loudness controller does not contain …", and the whole player ends with ERROR_CODE_FAILED_RUNTIME_CHECK.
 * Without it AAC sounds as it did on Android 14.
 */
@OptIn(UnstableApi::class)
class CouchRenderers(context: Context) : DefaultRenderersFactory(context) {

    override fun buildAudioRenderers(
        context: Context,
        extensionRendererMode: Int,
        mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean,
        audioSink: AudioSink,
        eventHandler: Handler,
        eventListener: AudioRendererEventListener,
        out: ArrayList<Renderer>,
    ) {
        out.add(
            MediaCodecAudioRenderer(
                context,
                codecAdapterFactory,
                mediaCodecSelector,
                enableDecoderFallback,
                eventHandler,
                eventListener,
                audioSink,
                /* loudnessCodecController = */ null,
            ),
        )
    }
}
