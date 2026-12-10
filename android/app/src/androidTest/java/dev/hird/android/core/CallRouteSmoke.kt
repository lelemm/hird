package dev.hird.android.core

import android.app.Instrumentation
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import android.os.SystemClock
import dev.hird.android.MainActivity
import dev.hird.android.notify.TelecomCalls

/** Real self-managed Telecom call on the emulator, with a disconnected controller fixture.
 * No provider, network media or remote recipient: drive the native audio route and check
 * a silent VOICE_COMMUNICATION playback track's actual routed device. */
internal fun Instrumentation.checkCallRoute(requireEarpiece: Boolean = false): String {
    val activity = startActivitySync(Intent(targetContext, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    val transport = object : FrameTransport {
        override fun start(onFrame: (String) -> Unit, onStatus: (String?) -> Unit) {}
        override fun send(json: String) {}
        override fun stop() {}
    }
    val hub = HubRuntime("route-smoke", null, Connection("demo"), Controller(transport, ViewStore()))
    val audio = targetContext.getSystemService(AudioManager::class.java)
    fun await(label: String, condition: () -> Boolean) {
        val until = SystemClock.uptimeMillis() + 10_000
        while (SystemClock.uptimeMillis() < until) {
            if (condition()) return
            SystemClock.sleep(100)
        }
        error("Timed out waiting for $label; HIRD output=${CallManager.output}, mode=${audio.mode}")
    }
    var playback: AudioTrack? = null
    try {
        runOnMainSync { TelecomCalls.outgoing(activity, hub, "thread:fixture/t1", "Audio route test") }
        await("real Telecom connection and ICE offer") { CallManager.phase == CallPhase.Offering }
        // The fixture never sends an SDP answer. Simulate only successful media readiness
        // to drive the same production activation path and real Android Telecom routing.
        runOnMainSync { TelecomCalls.phaseChanged(CallPhase.Active) }
        fun expect(output: CallOutput, device: Int) {
            await("Telecom $output") { CallManager.output == output }
            if (Build.VERSION.SDK_INT >= 31)
                await("system communication device $output") { audio.communicationDevice?.type == device }
            playback?.let { track -> await("actual playback $output") { track.routedDevice?.type == device } }
        }
        expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        val rate = 16_000
        val samples = ShortArray(rate)
        playback = AudioTrack.Builder()
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
            .setAudioFormat(AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(rate).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build())
            .setTransferMode(AudioTrack.MODE_STATIC).setBufferSizeInBytes(samples.size * 2).build().apply {
                check(write(samples, 0, samples.size) == samples.size)
                check(setLoopPoints(0, samples.size, -1) == AudioTrack.SUCCESS)
                play()
            }
        expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        val hasEarpiece = if (Build.VERSION.SDK_INT >= 31)
            audio.availableCommunicationDevices.any { it.type == AudioDeviceInfo.TYPE_BUILTIN_EARPIECE }
        else audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any { it.type == AudioDeviceInfo.TYPE_BUILTIN_EARPIECE }
        if (!hasEarpiece) {
            check(!requireEarpiece) { "Strict route test requires an earpiece exposed by the audio HAL" }
            // Some emulator audio HALs expose only a speaker. Do not pretend a second
            // physical route exists; still verify Telecom and actual playback on speaker.
            runOnMainSync { CallManager.useSpeaker(false) }
            expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
            runOnMainSync { CallManager.useSpeaker(true) }
            expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
            return "Real Telecom + communication playback: speaker confirmed (device has no earpiece)"
        }
        runOnMainSync { CallManager.useSpeaker(false) }
        expect(CallOutput.Earpiece, AudioDeviceInfo.TYPE_BUILTIN_EARPIECE)
        runOnMainSync { CallManager.useSpeaker(true) }
        expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        return "Real Telecom + communication playback: speaker -> earpiece -> speaker"
    } finally {
        playback?.release()
        runOnMainSync { CallManager.end(); activity.finish() }
    }
}
