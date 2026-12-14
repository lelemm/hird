package dev.hird.android.core

import android.app.KeyguardManager
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.PowerManager
import android.os.Process
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * One resumed desktop owns media playback. Serialize even across hub and activity changes.
 * All fields below belong to the worker. Android chooses the media route (including Bluetooth,
 * wired and USB), independently of the communication device controlled by Telecom.
 */
internal class DesktopPlayback(
    private val app: Context,
    private val currentHandle: () -> Long,
    private val unavailable: () -> Unit,
) {
    companion object {
        private val worker = Executors.newSingleThreadScheduledExecutor { run ->
            Thread({
                runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO) }
                run.run()
            }, "hird-desktop-audio").apply { isDaemon = true }
        }
        private var owner: DesktopPlayback? = null
    }

    private val audio by lazy { requireNotNull(app.getSystemService(AudioManager::class.java)) }
    private val power by lazy { requireNotNull(app.getSystemService(PowerManager::class.java)) }
    private val lock by lazy { requireNotNull(app.getSystemService(KeyguardManager::class.java)) }
    private val attributes by lazy {
        AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .setAllowedCapturePolicy(AudioAttributes.ALLOW_CAPTURE_BY_NONE).build()
    }
    private var handle = 0L
    private var request: AudioFocusRequest? = null
    private var focused = false
    private var playing = false
    private val errors = ArrayDeque<Long>(6)
    private var track: AudioTrack? = null
    private var timer: ScheduledFuture<*>? = null
    private var writer: ScheduledFuture<*>? = null
    private var block = ShortArray(960)

    fun start() = worker.execute {
        owner?.release()
        handle = currentHandle()
        if (handle == 0L) return@execute
        owner = this
        errors.clear()
        // AAudio reports route disconnections via its native error callback. Check that flag,
        // lock and call state off the audio thread, including on Android 10 and 11.
        timer = worker.scheduleWithFixedDelay({
            runCatching { checkDevice() }.onFailure { recover() }
        }, 0, 200, TimeUnit.MILLISECONDS)
    }

    fun stop() = worker.execute { if (owner === this) release() }

    private fun checkDevice() {
        if (handle != currentHandle()) return release()
        if (!power.isInteractive || lock.isKeyguardLocked || audio.mode != AudioManager.MODE_NORMAL) {
            abandon()
            return
        }
        if (request == null) {
            lateinit var next: AudioFocusRequest
            next = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(attributes)
                .setWillPauseWhenDucked(true)
                .setAcceptsDelayedFocusGain(true)
                .setOnAudioFocusChangeListener { change ->
                    worker.execute {
                        if (request !== next) return@execute
                        when (change) {
                            AudioManager.AUDIOFOCUS_GAIN -> focused = true
                            AudioManager.AUDIOFOCUS_LOSS -> fail()
                            else -> {
                                focused = false
                                stopDevice()
                            }
                        }
                    }
                }.build()
            request = next
            when (audio.requestAudioFocus(next)) {
                AudioManager.AUDIOFOCUS_REQUEST_GRANTED -> focused = true
                AudioManager.AUDIOFOCUS_REQUEST_DELAYED -> return
                else -> return fail()
            }
        }
        if (!focused) return
        if (!playing) open(true)
        else if (track == null && !NativeController.desktopAudioHealthy()) {
            if (recover()) runCatching { open(false) }.onFailure { recover() }
        }
    }

    private fun open(tryNative: Boolean) {
        playing = true
        when (NativeController.desktopAudioStart(handle, tryNative)) {
            1 -> return
            0 -> Unit
            else -> return release()
        }
        fun create(mask: Int): AudioTrack {
            val format = AudioFormat.ENCODING_PCM_16BIT
            val minimum = AudioTrack.getMinBufferSize(48000, mask, format)
            check(minimum > 0)
            return AudioTrack.Builder().setAudioAttributes(attributes)
                .setAudioFormat(AudioFormat.Builder().setChannelMask(mask)
                    .setEncoding(format).setSampleRate(48000).build())
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .setBufferSizeInBytes(maxOf(minimum, 3840)).build()
        }
        val device = runCatching { create(AudioFormat.CHANNEL_OUT_STEREO) }
            .getOrElse { create(AudioFormat.CHANNEL_OUT_MONO) }
        if (device.channelCount !in 1..2) {
            device.release()
            error("Unsupported audio layout")
        }
        block = ShortArray(device.channelCount * 480)
        track = device
        device.play()
        // Yield to lifecycle/focus changes between blocks. Blocking writes provide pacing
        // on this dedicated thread. No Java audio callback or per-block array allocation.
        writer = worker.scheduleWithFixedDelay({
            runCatching {
                check(NativeController.desktopAudioRead(block))
                var offset = 0
                while (offset < block.size) {
                    val n = device.write(block, offset, block.size - offset, AudioTrack.WRITE_BLOCKING)
                    check(n > 0)
                    offset += n
                }
            }.onFailure { recover() }
        }, 0, 1, TimeUnit.MILLISECONDS)
    }

    // Reopen on the next device tick. Never spin on a disconnected route.
    private fun recover(): Boolean {
        stopDevice()
        val now = android.os.SystemClock.elapsedRealtime()
        while (errors.isNotEmpty() && now - errors.first() >= 5000L) errors.removeFirst()
        errors.addLast(now)
        if (errors.size <= 5) return true
        fail()
        return false
    }

    private fun stopDevice() {
        if (!playing) return
        playing = false
        writer?.cancel(false)
        writer = null
        NativeController.desktopAudioStop()
        track?.let {
            runCatching { it.pause(); it.flush() }
            it.release()
            block.fill(0)
        }
        track = null
    }

    private fun abandon() {
        stopDevice()
        focused = false
        val old = request
        request = null
        if (old != null) runCatching { audio.abandonAudioFocusRequest(old) }
    }

    private fun release() {
        timer?.cancel(false)
        timer = null
        abandon()
        owner = null
    }

    private fun fail() {
        release()
        unavailable()
    }
}
