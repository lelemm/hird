package dev.hird.android.core

import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.hird.android.notify.CallService
import dev.hird.android.notify.TelecomCalls

/**
 * The process's one voice call (docs/07-ui.md#voice-calls-on-android). It belongs to the process, not to
 * the activity, so a call goes on with the screen off or another app in front; the foreground
 * service [CallService] (type microphone) holds it, with End in its notification.
 *
 * [CallMachine] decides; this carries its effects out: the peer ([CallPeer]), the audio
 * (owned by Android Telecom), `call.start` / `call.end` to the controller, the service. Main thread only;
 * the peer's callbacks are posted here.
 */
object CallManager {
    var phase by mutableStateOf(CallPhase.Idle); private set
    var reconnecting by mutableStateOf(false); private set
    var closing by mutableStateOf(false); private set
    var error by mutableStateOf<String?>(null); private set
    /** [SystemClock.elapsedRealtime] when the call became active. */
    var startedAt by mutableStateOf<Long?>(null); private set
    var muted by mutableStateOf(false); private set
    var output by mutableStateOf<CallOutput?>(null); private set
    var lines by mutableStateOf<List<CallLine>>(emptyList()); private set
    var key by mutableStateOf<String?>(null); private set
    var title by mutableStateOf(""); private set
    /**
     * The hub the call was started on (P404): the call stays with it when another hub is
     * selected, and the call bar then names it.
     */
    var hubKey by mutableStateOf<String?>(null); private set
    /** A failure stays on screen until dismissed. */
    var dismissed by mutableStateOf(true); private set

    private val main = Handler(Looper.getMainLooper())
    private val machine = CallMachine()
    private var app: Context? = null
    private var controller: Controller? = null
    private var peer: CallPeer? = null
    private var peerGeneration = 0L
    private var proximity: CallProximity? = null
    internal var incomingId: String? = null; private set
    private var serviceId: String? = null
    private var attemptId = ""
    private val tick = Runnable { apply(machine.tick(now())) }
    private val frames: (FrameUpdate) -> Unit = { update -> onFrame(update) }

    private fun now() = SystemClock.elapsedRealtime()

    /** Starts a call with the thread whose composer is [key]. RECORD_AUDIO must be granted. */
    fun start(context: Context, key: String, title: String) {
        if (phase.live || closing) return
        val rt = HirdRuntime.selected ?: return
        TelecomCalls.outgoing(context, rt, key, title)
    }

    internal fun startFailed(rt: HubRuntime, key: String, title: String, why: String) {
        if (phase.live || closing) return
        hubKey = rt.key
        this.key = key
        this.title = title
        incomingId = null
        lines = emptyList()
        dismissed = false
        machine.startFailed(why)
        sync()
    }

    /** Telecom accepted the connection; it is now safe to open the microphone and peer. */
    internal fun startFromTelecom(context: Context, key: String, title: String, rt: HubRuntime, invitation: String? = null) {
        if (phase.live || closing) return
        val ctl = rt.controller
        app = context.applicationContext
        controller = ctl
        hubKey = rt.key
        this.key = key
        this.title = title
        incomingId = invitation
        serviceId = TelecomCalls.activeId
        lines = emptyList()
        muted = false
        dismissed = false
        val f = CallFrame.of(CallWire.callFor(key, ctl.store::view))
        attemptId = java.util.UUID.randomUUID().toString()
        ctl.store.listeners += frames
        apply(machine.start(key, f.state, now(), f.error, f.callId))
        if (invitation == null) dev.hird.android.notify.CallActivity.open(context)
    }

    internal fun telecomDisconnected() = apply(machine.telecomDisconnected())

    fun end() = apply(machine.end())

    fun dismiss() { dismissed = true }

    fun mute(on: Boolean) {
        muted = on
        peer?.setMuted(on)
        app?.let { CallService.update(it) }
    }

    fun useSpeaker(on: Boolean) {
        if (!machine.phase.live) return
        serviceId?.let { TelecomCalls.useSpeaker(it, on) }
    }

    /** Only the exact current Telecom connection can publish its actual output. */
    internal fun telecomOutputChanged(id: String, route: CallOutput?) {
        if (serviceId == id && machine.phase.live) outputChanged(route)
    }

    /** Retry releases the peer but preserves an active call; explicit Quit/Remove ends it. */
    fun controllerStopping(ctl: Controller, keepCall: Boolean = false) {
        if (ctl !== controller || !phase.live) return
        if (keepCall) apply(machine.peerFailed("The hub connection was interrupted."))
        else end()
    }

    /** The call's hub's name, when the phone has more than one hub. */
    val hubName: String? get() = hubKey?.let { HirdRuntime.running[it]?.name }

    /** The shell carries this call even while the chat is closed or the hub is hidden. */
    private fun onFrame(update: FrameUpdate) {
        val k = key ?: return
        val ctl = controller ?: return
        if (update.stopped != null) {
            apply(machine.peerFailed("The call controller stopped."))
            return
        }
        if (!phase.live || phase == CallPhase.Preparing) return
        val call = CallWire.callFor(k, ctl.store::view) ?: return
        val f = CallFrame.of(call)
        // The old thread can publish its last answer, transcript or failure while the
        // next start is in flight. Older controllers omit the token and use the baseline.
        if (f.attemptId != null && f.attemptId != attemptId) return
        lines = f.lines
        if (phase == CallPhase.Offering) f.answer?.let { apply(machine.answer(f.callId, it, now())) }
        val effects = machine.controller(f.state, f.error, exactAttempt = f.attemptId == attemptId)
        if (effects.isNotEmpty()) apply(effects)
    }

    private fun apply(effects: List<CallEffect>) {
        // Publish the terminal phase before sending End or releasing local audio resources.
        if (!machine.phase.live) sync()
        for (fx in effects) when (fx) {
            CallEffect.CreateOffer -> open()
            is CallEffect.SendStart -> controller?.send(CallWire.START,
                CallWire.startPayload(fx.key, fx.sdp, app?.let(VoiceLanguage::current)) + mapOf("attemptId" to attemptId) +
                    (incomingId?.let { mapOf("incomingCallId" to it) } ?: emptyMap()))
            is CallEffect.ApplyAnswer -> peer?.applyAnswer(fx.sdp)
            is CallEffect.SendEnd -> controller?.send(CallWire.END, CallWire.endPayload(fx.key) + ("attemptId" to attemptId))
            is CallEffect.Media -> controller?.send(CallWire.READY, mapOf("key" to fx.key, "connected" to fx.connected, "attemptId" to attemptId))
            is CallEffect.SendPause -> controller?.send(CallWire.PAUSE, CallWire.endPayload(fx.key) + ("attemptId" to attemptId))
            CallEffect.ClosePeer -> close()
        }
        sync()
    }

    private fun open() {
        val context = app ?: return
        val id = serviceId ?: return
        CallService.start(context, id).onFailure { failure ->
            main.post { foregroundFailed(id, failure.message) }
        }
    }

    /** Android has promoted the exact requested call service; only now open audio. */
    internal fun foregroundReady(id: String) {
        if (serviceId != id || machine.phase != CallPhase.Preparing || peer != null) return
        val context = app ?: return
        runCatching { openMedia(context) }.onFailure { foregroundFailed(id, it.message) }
    }

    internal fun foregroundFailed(id: String, why: String?) {
        if (serviceId != id || !machine.phase.live) return
        apply(machine.peerFailed("The Android call service could not run: ${why ?: "unknown error"}"))
    }

    private fun openMedia(context: Context) {
        // Telecom owns communication mode, focus and routing for the self-managed call.
        // Never race it with AudioManager.setCommunicationDevice or legacy speakerphone flags.
        proximity = CallProximity(context)
        outputChanged(serviceId?.let(TelecomCalls::currentOutput))
        val generation = ++peerGeneration
        // A callback already queued by the previous peer must not affect its replacement.
        peer = CallPeer(context, object : CallPeer.Listener {
            override fun onOffer(sdp: String) { main.post { if (generation == peerGeneration) apply(machine.offer(sdp, now())) } }
            override fun onConnected() { main.post { if (generation == peerGeneration) apply(machine.connected(now())) } }
            override fun onLost() { main.post { if (generation == peerGeneration) apply(machine.lost(now())) } }
            override fun onFailed(why: String) { main.post { if (generation == peerGeneration) apply(machine.peerFailed(why)) } }
        }).also { it.start() }
    }

    private fun outputChanged(route: CallOutput?) {
        output = route
        proximity?.setEnabled(callNeedsProximity(machine.phase.live, route))
    }

    private fun close() {
        ++peerGeneration
        peer?.close(); peer = null
        output = null
        proximity?.setEnabled(false)
        proximity = null
        controller?.store?.listeners?.remove(frames)
        val context = app
        val id = serviceId
        serviceId = null
        val stopService = id?.let { CallService.finish(it) } == true
        // Service shutdown can wait on Android system services. Do not acquire audio
        // for the next call/dictation until this old release completes.
        closing = true
        Thread({
            val service = runCatching { if (context != null && stopService) context.stopService(Intent(context, CallService::class.java)) }
            main.post {
                closing = false
                service.exceptionOrNull()?.let {
                    error = "Could not release call audio: ${it.message}"
                }
            }
        }, "hird-call-release").apply { isDaemon = true; start() }
    }

    private fun sync() {
        phase = machine.phase
        reconnecting = machine.reconnecting
        error = machine.error
        startedAt = machine.startedAt
        main.removeCallbacks(tick)
        machine.deadline?.let { main.postDelayed(tick, (it - now()).coerceAtLeast(0)) }
        if (phase.live) app?.let { CallService.update(it) }
        TelecomCalls.phaseChanged(phase)
    }
}
