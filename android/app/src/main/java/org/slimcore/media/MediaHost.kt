package org.slimcore.media

import android.Manifest.permission.*
import android.content.Context
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.hardware.camera2.CameraManager
import android.media.*
import android.media.AudioFormat.*
import android.os.SystemClock
import java.io.Closeable
import java.util.concurrent.atomic.AtomicBoolean

/**
 * A HIRD call's media lease. Create a fresh host for each opening and call close on viewer loss.
 * Callers arm the lease only from the foreground UI after local opt-in.
 */
class MediaHost(context: Context) : Closeable {
    private val app = context.applicationContext
    private val audio = requireNotNull(app.getSystemService(AudioManager::class.java))
    private val cameras = requireNotNull(app.getSystemService(CameraManager::class.java))
    private val lease = MediaLease()
    private val streams = mutableMapOf<MediaUse, Closeable>()

    @Synchronized fun beginForeground(microphoneOptIn: Boolean) {
        lease.begin(microphoneOptIn)
    }

    fun setCamera(enabled: Boolean) {
        val old = synchronized(this) {
            if (enabled) require(app.checkSelfPermission(CAMERA) == PERMISSION_GRANTED)
            lease.camera(enabled)
            if (enabled) null else streams.remove(MediaUse.Camera)
        }
        old?.let(::release)
    }

    @Synchronized private fun allowed(use: MediaUse): Boolean {
        val permission = when (use) {
            MediaUse.Playback -> null
            MediaUse.Microphone -> RECORD_AUDIO
            MediaUse.Camera -> CAMERA
        }
        return lease.allows(use) && (permission == null || app.checkSelfPermission(permission) == PERMISSION_GRANTED)
    }

    private fun requireAllowed(use: MediaUse) {
        check(allowed(use)) { "No foreground Teams media grant" }
    }

    private fun <T : Closeable> install(use: MediaUse, make: () -> T): T = synchronized(this) {
        requireAllowed(use)
        check(use != MediaUse.Playback || use !in streams) { "Teams playback already owns focus" }
        val stream = make()
        streams.put(use, stream)?.let(::release)
        stream
    }

    override fun close() {
        val closing = synchronized(this) {
            lease.close()
            streams.values.toList().also { streams.clear() }
        }
        closing.forEach(::release)
    }

    private fun access(use: MediaUse) = if (allowed(use)) "available" else "consent"

    companion object {
        // Native release can block. The logical grant is revoked before queuing any release.
        private val cleanup = java.util.concurrent.Executors.newSingleThreadExecutor { run ->
            Thread(run, "TeamsMediaRelease").apply { isDaemon = true }
        }

        private fun release(stream: Closeable) {
            cleanup.execute { runCatching { stream.close() } }
        }
    }

    private fun routes(input: Boolean) = audio.getDevices(
        if (input) AudioManager.GET_DEVICES_INPUTS else AudioManager.GET_DEVICES_OUTPUTS
    )

    // Flat groups of four strings avoid separators in vendor labels.
    fun devices(): Array<String> = buildList {
        for (input in listOf(false, true)) {
            val kind = if (input) "mic" else "speaker"
            val state = access(if (input) MediaUse.Microphone else MediaUse.Playback)
            val devices = routes(input)
            if (devices.isNotEmpty()) addAll(listOf(kind, "default", state, "Android default"))
            for (device in devices) addAll(listOf(kind, device.id.toString(), state,
                "${device.productName} (type ${device.type})"))
        }
        for (id in cameras.cameraIdList) addAll(listOf("camera", id, access(MediaUse.Camera), "Camera $id"))
    }.toTypedArray()

    private fun route(input: Boolean, id: String) =
        if (id == "default") null else routes(input).single { it.id.toString() == id }

    private fun format(rate: Int, mask: Int) = AudioFormat.Builder()
        .setEncoding(ENCODING_PCM_16BIT).setChannelMask(mask).setSampleRate(rate).build()

    fun speaker(id: String, rate: Int, channels: Int): Playback = install(MediaUse.Playback) {
        val mask = if (channels == 1) CHANNEL_OUT_MONO else CHANNEL_OUT_STEREO
        val attributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build()
        val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
            .setAudioAttributes(attributes).setOnAudioFocusChangeListener {
                if (it != AudioManager.AUDIOFOCUS_GAIN) close()
            }.setWillPauseWhenDucked(true).build()
        val track = AudioTrack.Builder().setAudioAttributes(attributes)
            .setAudioFormat(format(rate, mask)).setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(AudioTrack.getMinBufferSize(rate, mask, ENCODING_PCM_16BIT))
            .build()
        val stream = Playback(track, audio, focus,
            checkGrant = { requireAllowed(MediaUse.Playback) }, onClose = ::close)
        try {
            check(track.sampleRate == rate && track.channelCount == channels)
            route(false, id)?.let { check(track.setPreferredDevice(it)) }
            check(audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED)
            track.play()
            lease.focusGranted()
            stream
        } catch (e: Throwable) {
            stream.close()
            throw e
        }
    }

    fun microphone(id: String, rate: Int, channels: Int): Capture = install(MediaUse.Microphone) {
        val mask = if (channels == 1) CHANNEL_IN_MONO else CHANNEL_IN_STEREO
        val record = AudioRecord.Builder().setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
            .setAudioFormat(format(rate, mask))
            .setBufferSizeInBytes(AudioRecord.getMinBufferSize(rate, mask, ENCODING_PCM_16BIT))
            .build()
        try {
            check(record.sampleRate == rate && record.channelCount == channels)
            route(true, id)?.let { check(record.setPreferredDevice(it)) }
            record.startRecording()
            check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING)
            Capture(record) { requireAllowed(MediaUse.Microphone) }
        } catch (e: Throwable) {
            record.release()
            throw e
        }
    }

    fun camera(id: String, width: Int, height: Int, fps: Int): Video {
        requireAllowed(MediaUse.Camera)
        val cameraId = if (id == "default") cameras.cameraIdList.first() else id
        return Video.open(cameras, cameraId, width, height, fps,
            install = { video -> install(MediaUse.Camera) { video } },
            checkGrant = { requireAllowed(MediaUse.Camera) })
    }
}

class Playback(
    private val track: AudioTrack, private val audio: AudioManager, private val focus: AudioFocusRequest,
    private val checkGrant: () -> Unit, private val onClose: () -> Unit,
) : Closeable {
    private val open = AtomicBoolean(true)

    fun write(samples: ShortArray) {
        var pos = 0
        while (pos < samples.size) {
            checkGrant()
            val count = synchronized(this) {
                check(open.get())
                track.write(samples, pos, samples.size - pos, AudioTrack.WRITE_NON_BLOCKING)
            }
            check(count >= 0) { "AudioTrack.write $count" }
            if (count == 0) Thread.sleep(2)
            pos += count
        }
    }

    override fun close() {
        if (!open.getAndSet(false)) return
        onClose()
        synchronized(this) {
            try { track.release() } finally { audio.abandonAudioFocusRequest(focus) }
        }
    }
}

class Capture(private val record: AudioRecord, private val checkGrant: () -> Unit) : Closeable {
    private var open = true
    private val samples = ShortArray((record.sampleRate / 50) * record.channelCount)

    fun read(timeoutMs: Int): ShortArray? {
        val deadline = SystemClock.elapsedRealtime() + timeoutMs
        while (true) {
            checkGrant()
            val count = synchronized(this) {
                check(open)
                record.read(samples, 0, samples.size, AudioRecord.READ_NON_BLOCKING)
            }
            checkGrant()
            check(count >= 0) { "AudioRecord.read $count" }
            if (count > 0) return samples.copyOf(count)
            val remaining = deadline - SystemClock.elapsedRealtime()
            if (remaining <= 0) return null
            Thread.sleep(minOf(remaining, 2L))
        }
    }

    @Synchronized override fun close() {
        if (!open) return
        open = false
        record.release()
    }
}
