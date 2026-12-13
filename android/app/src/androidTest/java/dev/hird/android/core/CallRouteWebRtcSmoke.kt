package dev.hird.android.core

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Instrumentation
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.graphics.Rect
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import android.view.InputDevice
import android.view.MotionEvent
import dev.hird.android.MainActivity
import dev.hird.android.notify.TelecomCalls
import org.webrtc.DataChannel
import org.webrtc.IceCandidate
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpTransceiver
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.audio.JavaAudioDeviceModule
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.PI
import kotlin.math.sin

/** A real local WebRTC answerer. Its audio source is synthetic PCM and its own playout
 * is disabled. There is no remote recipient, external service or external ICE server. */
private class LocalAnswerer(context: Context) : AutoCloseable {
    private var sample = 0L
    private val module = JavaAudioDeviceModule.builder(context)
        .setAudioFormat(AudioFormat.ENCODING_PCM_16BIT)
        .setUseHardwareAcousticEchoCanceler(false)
        .setUseHardwareNoiseSuppressor(false)
        .setAudioBufferCallback { buffer, _, channels, rate, _, timestamp ->
            val pcm = buffer.duplicate().order(ByteOrder.nativeOrder())
            pcm.clear()
            // Replace every input sample with a low-amplitude test tone, not microphone data.
            val count = pcm.capacity() / 2
            repeat(count) { i ->
                val value = (sin(2 * PI * 440 * (sample / channels).toDouble() / rate) * 1500).toInt()
                pcm.putShort(i * 2, value.toShort())
                sample++
            }
            timestamp
        }.createAudioDeviceModule()
    private val factory = PeerConnectionFactory.builder().setAudioDeviceModule(module).createPeerConnectionFactory()
    private val source = factory.createAudioSource(MediaConstraints())
    private val track = factory.createAudioTrack("route-test-tone", source)
    private val gathering = CallOfferGathering()
    private var channel: DataChannel? = null
    private val pc = factory.createPeerConnection(PeerConnection.RTCConfiguration(emptyList()).apply {
        sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
        bundlePolicy = PeerConnection.BundlePolicy.MAXBUNDLE
        rtcpMuxPolicy = PeerConnection.RtcpMuxPolicy.REQUIRE
        continualGatheringPolicy = PeerConnection.ContinualGatheringPolicy.GATHER_ONCE
    }, object : PeerConnection.Observer {
        override fun onSignalingChange(state: PeerConnection.SignalingState?) {}
        override fun onIceConnectionChange(state: PeerConnection.IceConnectionState?) {}
        override fun onIceConnectionReceivingChange(receiving: Boolean) {}
        override fun onIceGatheringChange(state: PeerConnection.IceGatheringState?) {
            synchronized(gathering) { gathering.complete = state == PeerConnection.IceGatheringState.COMPLETE }
        }
        override fun onIceCandidate(candidate: IceCandidate?) {
            if (candidate != null) synchronized(gathering) { gathering.add(candidate.sdpMid, candidate.sdpMLineIndex, candidate.sdp) }
        }
        override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>?) {
            synchronized(gathering) { candidates?.forEach { gathering.remove(it.sdpMid, it.sdpMLineIndex, it.sdp) } }
        }
        override fun onAddStream(stream: MediaStream?) {}
        override fun onRemoveStream(stream: MediaStream?) {}
        override fun onDataChannel(data: DataChannel?) { channel = data }
        override fun onRenegotiationNeeded() {}
    }) ?: error("Could not make local WebRTC answerer")

    fun answer(offer: String): String {
        pc.setAudioPlayout(false)
        // Send only the generated test tone; the HIRD peer will not transmit its microphone.
        awaitSdp { pc.setRemoteDescription(it, SessionDescription(SessionDescription.Type.OFFER, offer)) }
        val audio = pc.transceivers.first { it.receiver.track()?.kind() == "audio" }
        check(audio.sender.setTrack(track, false))
        check(audio.setDirection(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY))
        val answer = awaitSdp { pc.createAnswer(it, MediaConstraints()) } ?: error("No local answer")
        awaitSdp { pc.setLocalDescription(it, answer) }
        synchronized(gathering) { gathering.descriptionSet = true }
        val until = SystemClock.uptimeMillis() + 15_000
        while (SystemClock.uptimeMillis() < until) {
            val snapshot = pc.localDescription?.description
            synchronized(gathering) { gathering.offer(snapshot, false) }?.let { return it }
            SystemClock.sleep(50)
        }
        error("Local answer has no gathered addresses")
    }

    private fun awaitSdp(op: (SdpObserver) -> Unit): SessionDescription? {
        val done = CountDownLatch(1)
        var result: SessionDescription? = null
        var error: String? = null
        op(object : SdpObserver {
            override fun onCreateSuccess(desc: SessionDescription?) { result = desc; done.countDown() }
            override fun onSetSuccess() { done.countDown() }
            override fun onCreateFailure(why: String?) { error = why ?: "create failed"; done.countDown() }
            override fun onSetFailure(why: String?) { error = why ?: "set failed"; done.countDown() }
        })
        check(done.await(10, TimeUnit.SECONDS)) { "Local SDP operation timed out" }
        check(error == null) { error.orEmpty() }
        return result
    }

    fun sentPackets(): Long {
        val done = CountDownLatch(1)
        var packets = 0L
        pc.getStats { report ->
            packets = report.statsMap.values.filter { it.type == "outbound-rtp" && it.members["kind"] == "audio" }
                .sumOf { (it.members["packetsSent"] as? Number)?.toLong() ?: 0L }
            done.countDown()
        }
        check(done.await(3, TimeUnit.SECONDS)) { "WebRTC stats timed out" }
        return packets
    }

    override fun close() {
        channel?.dispose()
        pc.close()
        pc.dispose()
        track.dispose()
        source.dispose()
        factory.dispose()
        module.release()
    }
}

/** Actual HIRD WebRTC media readiness and Telecom route changes, with no provider needed. */
internal fun Instrumentation.checkWebRtcCallRoute(incoming: Boolean = false): String {
    val activity = startActivitySync(Intent(targetContext, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    val offer = AtomicReference<String>()
    val attempt = AtomicReference<String>()
    val invitation = "local-${java.util.UUID.randomUUID()}"
    val events = java.util.concurrent.CopyOnWriteArrayList<String>()
    val store = ViewStore()
    val transport = object : FrameTransport {
        override fun start(onFrame: (String) -> Unit, onStatus: (String?) -> Unit) {}
        override fun send(json: String) {
            val command = FrameJson.parseToJsonElement(json)
            val payload = command["payload"]
            when (command["command"].text) {
                CallWire.ANSWER -> events.add("answer/" + payload["id"].text)
                CallWire.START -> {
                    events.add("start/" + payload["incomingCallId"].text)
                    attempt.set(payload["attemptId"].text)
                    offer.set(payload["sdpOffer"].text)
                }
                CallWire.READY -> events.add(if (payload["attemptId"].text == attempt.get())
                    "ready/" + payload["connected"].flag() else "wrong attempt")
                CallWire.END -> events.add("end")
            }
        }
        override fun stop() {}
    }
    val hub = HubRuntime("webrtc-route-smoke", null, Connection("demo"), Controller(transport, store))
    val audio = targetContext.getSystemService(AudioManager::class.java)
    fun await(label: String, condition: () -> Boolean) {
        val until = SystemClock.uptimeMillis() + 15_000
        while (SystemClock.uptimeMillis() < until) {
            if (condition()) return
            SystemClock.sleep(100)
        }
        error("Timed out waiting for $label; phase=${CallManager.phase}, output=${CallManager.output}, error=${CallManager.error}")
    }
    // The heads-up notification can be the active window while the consent dialog
    // is already visible. Compose exports virtual children under the app window.
    fun appText(label: String): AccessibilityNodeInfo? {
        fun find(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
            if (node == null) return null
            if (node.packageName?.toString() == targetContext.packageName &&
                node.text?.toString() == label && node.isVisibleToUser) return node
            for (i in 0 until node.childCount) find(node.getChild(i))?.let { return it }
            return null
        }
        return uiAutomation.windows.firstNotNullOfOrNull { find(it.root) } ?: find(uiAutomation.rootInActiveWindow)
    }
    var answerer: LocalAnswerer? = null
    try {
        if (incoming) {
            // Exercise the notification's actual Answer PendingIntent and consent path.
            // This fixture requires an isolated emulator with microphone permission.
            runOnMainSync {
                TelecomCalls.updateIncoming(activity, hub, jsonOf(
                    "id" to invitation, "threadId" to "fixture/t1", "title" to "Local test call",
                    "agent" to "Fixture", "target" to "fixture", "reason" to "Incoming call smoke"))
            }
            val manager = targetContext.getSystemService(NotificationManager::class.java)
            fun ring() = manager.activeNotifications.firstOrNull { it.notification.channelId == "hird.incoming_call" }
            await("incoming notification") { ring() != null }
            check(events.isEmpty()) { "Media started before Answer" }
            val notification = checkNotNull(ring()).notification
            val answerAction = notification.actions.firstOrNull { it.title.toString().contains("Answer", ignoreCase = true) }
                ?: notification.actions.last()
            uiAutomation.serviceInfo = uiAutomation.serviceInfo.apply {
                flags = flags or AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
            }
            answerAction.actionIntent.send()
            await("Answer or consent dialog") {
                if (events.isNotEmpty()) return@await true
                val button = appText("Continue") ?: return@await false
                val bounds = Rect().also { button.getBoundsInScreen(it) }
                if (bounds.isEmpty) return@await false
                val down = SystemClock.uptimeMillis()
                for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
                    val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action,
                        bounds.exactCenterX(), bounds.exactCenterY(), 0)
                    event.source = InputDevice.SOURCE_TOUCHSCREEN
                    try { uiAutomation.injectInputEvent(event, true) } finally { event.recycle() }
                }
                events.isNotEmpty()
            }
        } else runOnMainSync { TelecomCalls.outgoing(activity, hub, "thread:fixture/t1", "WebRTC route test") }
        await("production ICE offer") { offer.get() != null }
        check(!attempt.get().isNullOrBlank())
        val expected = if (incoming) listOf("answer/$invitation", "start/$invitation") else listOf("start/null")
        check(events == expected) { "Unexpected setup events $events" }
        // A terminal frame for an earlier attempt on this thread must not close the new peer.
        store.ingest(jsonOf("views" to mapOf("shell" to mapOf("voiceCall" to mapOf(
            "key" to "thread:fixture/t1", "state" to "error", "attemptId" to "previous",
            "error" to "Stale failure")))).toString())
        runOnMainSync { check(CallManager.phase == CallPhase.Offering) }
        answerer = LocalAnswerer(targetContext)
        val answer = answerer.answer(offer.get())
        store.ingest(jsonOf("views" to mapOf("shell" to mapOf("voiceCall" to mapOf(
            "key" to "thread:fixture/t1", "state" to "connecting", "callId" to "local-answer",
            "attemptId" to attempt.get(), "answer" to answer)))).toString())
        await("real ICE and data channel") { CallManager.phase == CallPhase.Active }
        check(events == expected + "ready/true") { "Unexpected readiness events $events" }
        if (incoming) {
            await("active incoming call UI") {
                appText("Connected") != null
            }
            await("incoming audio packets") { answerer.sentPackets() > 0 }
            store.ingest(jsonOf("views" to mapOf("shell" to mapOf("voiceCall" to mapOf(
                "key" to "thread:fixture/t1", "state" to "error", "attemptId" to attempt.get(),
                "error" to "Fixture interruption")))).toString())
            await("persistent interruption reason") {
                CallManager.phase == CallPhase.Failed &&
                    appText("Fixture interruption") != null
            }
            check(events == expected + "ready/true")
            return "Incoming Telecom notification, Answer, local WebRTC audio, interruption UI passed"
        }
        var lastPackets = 0L
        fun expect(output: CallOutput, device: Int) {
            await("confirmed Telecom $output") { CallManager.output == output }
            if (Build.VERSION.SDK_INT >= 31) await("system communication device $output") { audio.communicationDevice?.type == device }
            // Public playback configurations may redact device IDs even for the local app.
            // The instrumentation shell can inspect Android's real active player and route.
            val deviceId = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).first { it.type == device }.id
            val pid = Process.myPid()
            await("WebRTC playback on $output") {
                val dump = uiAutomation.executeShellCommand("dumpsys audio").let {
                    ParcelFileDescriptor.AutoCloseInputStream(it).bufferedReader().use { reader -> reader.readText() }
                }
                dump.lineSequence().any { line ->
                    line.contains("AudioPlaybackConfiguration piid:") &&
                        line.contains("u/pid:") && line.contains("/$pid state:started") &&
                        line.contains("type:android.media.AudioTrack") &&
                        line.contains("usage=USAGE_VOICE_COMMUNICATION") &&
                        line.substringAfter("deviceIds:[", "").substringBefore("]").split(",").any { it.trim() == deviceId.toString() }
                }
            }
            await("outbound audio packets while on $output") {
                val packets = answerer.sentPackets()
                if (packets > lastPackets) { lastPackets = packets; true } else false
            }
            check(CallManager.phase == CallPhase.Active) { "Call did not stay active on $output" }
            sendStatus(0, android.os.Bundle().apply {
                putString("stream", "$output: active WebRTC playback on device $deviceId, audio RTP flowing\n")
            })
        }
        fun clickRoute(description: String) {
            fun find(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
                if (node == null) return null
                if (node.contentDescription?.toString() == description) return node
                for (i in 0 until node.childCount) find(node.getChild(i))?.let { return it }
                return null
            }
            await("route button $description") {
                val node = find(uiAutomation.rootInActiveWindow) ?: return@await false
                node.performAction(AccessibilityNodeInfo.ACTION_CLICK)
            }
        }
        expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        clickRoute("Switch to earpiece or headset")
        expect(CallOutput.Earpiece, AudioDeviceInfo.TYPE_BUILTIN_EARPIECE)
        clickRoute("Switch to speaker")
        expect(CallOutput.Speaker, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
        return "Real HIRD WebRTC call + Telecom: speaker -> earpiece -> speaker; active throughout"
    } finally {
        runOnMainSync {
            if (incoming) TelecomCalls.updateIncoming(activity, hub, null)
            CallManager.end()
            activity.finish()
        }
        answerer?.close()
    }
}
