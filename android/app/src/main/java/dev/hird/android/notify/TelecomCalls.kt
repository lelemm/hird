package dev.hird.android.notify

import android.app.ActivityOptions
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Person
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.OutcomeReceiver
import android.telecom.CallAudioState
import android.telecom.CallEndpoint
import android.telecom.CallEndpointException
import android.telecom.Connection
import android.telecom.ConnectionRequest
import android.telecom.ConnectionService
import android.telecom.DisconnectCause
import android.telecom.PhoneAccount
import android.telecom.PhoneAccountHandle
import android.telecom.TelecomManager
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.hird.android.R
import dev.hird.android.core.CallManager
import dev.hird.android.core.CallOutput
import dev.hird.android.core.CallRouteSelection
import dev.hird.android.core.CallPhase
import dev.hird.android.core.CallWire
import dev.hird.android.core.HubRuntime
import dev.hird.android.core.get
import dev.hird.android.core.text
import dev.hird.android.core.long
import kotlinx.serialization.json.JsonObject
import java.util.UUID

/** A self-managed, app-internal VoIP account. No SIM/PSTN number or external URI is dialled. */
object TelecomCalls {
    data class Incoming(val hub: HubRuntime, val id: String, val thread: String, val title: String,
                        val agent: String, val target: String, val reason: String,
                        /** How much longer the hub keeps this call ringing (its configured wait, less time already rung). */
                        val ringMs: Long = DEFAULT_RING_MS) {
        val caller: String get() = "${title.ifBlank { thread }} · ${agent.ifBlank { "Agent" }}"
    }
    enum class Response(val wire: String) {
        Decline("decline"),
        CallBackIn15Minutes("callBackIn15Minutes"),
        CallBackIn30Minutes("callBackIn30Minutes"),
        CallBackIn60Minutes("callBackIn60Minutes"),
        UserWillCallBackLater("userWillCallBackLater"),
        Unavailable("unavailable"),
    }

    private data class Outgoing(val id: String, val hub: HubRuntime, val key: String, val title: String)

    var incoming by mutableStateOf<Incoming?>(null); private set
    private var outgoing: Outgoing? = null
    private var connection: HirdConnection? = null
    private var context: Context? = null
    private var answering: Incoming? = null
    val activeId: String? get() = answering?.id ?: outgoing?.id
    val activeAgent: String? get() = answering?.agent
    val activeTarget: String? get() = answering?.target ?: outgoing?.key?.removePrefix("thread:")?.substringBefore('/')
    val activeThread: String? get() = answering?.thread ?: outgoing?.key?.removePrefix("thread:")
    private val seen = mutableMapOf<String, String>()
    private val main = Handler(Looper.getMainLooper())
    private const val CHANNEL = "hird.incoming_call"
    private const val RING_ID = 43
    private const val EXTRA_ID = "dev.hird.android.CALL_ID"
    /** An older hub does not send `ringTimeoutSecs`; it rang for 45 s. */
    private const val DEFAULT_RING_MS = 45_000L

    private fun telecom(ctx: Context): TelecomManager = ctx.getSystemService(TelecomManager::class.java)
    private fun account(ctx: Context) = PhoneAccountHandle(ComponentName(ctx, HirdConnectionService::class.java), "hird-voip")
    private fun register(ctx: Context): PhoneAccountHandle {
        val handle = account(ctx)
        telecom(ctx).registerPhoneAccount(PhoneAccount.builder(handle, "HIRD voice")
            .setCapabilities(PhoneAccount.CAPABILITY_SELF_MANAGED)
            .setSupportedUriSchemes(listOf("hird")).build())
        return handle
    }

    fun updateIncoming(ctx: Context, hub: HubRuntime, snapshot: JsonObject?) {
        context = ctx.applicationContext
        val id = snapshot["id"].text
        if (id == null) {
            seen.remove(hub.key)
            if (incoming?.hub === hub) withdraw(DisconnectCause.CANCELED)
            return
        }
        if (seen.put(hub.key, id) == id) return
        val thread = snapshot["threadId"].text ?: return
        if (incoming != null || outgoing != null || answering != null || CallManager.phase.live || CallManager.closing) {
            hub.controller.send("shell.dismissAgentCall", mapOf("id" to id, "action" to Response.Unavailable.wire))
            return
        }
        incoming = Incoming(hub, id, thread, snapshot["title"].text.orEmpty(), snapshot["agent"].text.orEmpty(),
            snapshot["target"].text.orEmpty(), snapshot["reason"].text.orEmpty(),
            snapshot["ringTimeoutSecs"].long?.takeIf { it > 0 }?.let { it * 1000 } ?: DEFAULT_RING_MS)
        runCatching {
            val handle = register(ctx)
            telecom(ctx).addNewIncomingCall(handle, Bundle().apply { putString(EXTRA_ID, id) })
            main.postDelayed({
                if (incoming?.id == id && connection?.id != id) respond(id, Response.Unavailable)
            }, 15_000)
        }.onFailure { respond(id, Response.Unavailable) }
    }

    fun outgoing(ctx: Context, hub: HubRuntime, key: String, title: String) {
        context = ctx.applicationContext
        if (outgoing != null || answering != null || CallManager.closing || CallManager.phase.live) return
        incoming?.let { respond(it.id, Response.Unavailable) }
        val id = UUID.randomUUID().toString()
        outgoing = Outgoing(id, hub, key, title)
        runCatching {
            val handle = register(ctx)
            telecom(ctx).placeCall(Uri.fromParts("hird", id, null), Bundle().apply {
                putParcelable(TelecomManager.EXTRA_PHONE_ACCOUNT_HANDLE, handle)
                putBundle(TelecomManager.EXTRA_OUTGOING_CALL_EXTRAS, Bundle().apply { putString(EXTRA_ID, id) })
            })
            main.postDelayed({
                if (outgoing?.id == id && connection?.id != id) failOutgoing(id)
            }, 15_000)
        }.onFailure { failOutgoing(id) }
    }

    internal fun createIncoming(request: ConnectionRequest): Connection {
        val call = incoming?.takeIf { it.id == request.extras?.getString(EXTRA_ID) }
            ?: return Connection.createFailedConnection(DisconnectCause(DisconnectCause.CANCELED))
        return HirdConnection(call.id, true).apply {
            connection = this
            setCallerDisplayName(call.caller, TelecomManager.PRESENTATION_ALLOWED)
            setAddress(Uri.fromParts("hird", call.id, null), TelecomManager.PRESENTATION_ALLOWED)
            setRinging()
        }
    }

    internal fun createOutgoing(request: ConnectionRequest): Connection {
        val call = outgoing?.takeIf { it.id == request.address?.schemeSpecificPart }
            ?: return Connection.createFailedConnection(DisconnectCause(DisconnectCause.CANCELED))
        return HirdConnection(call.id, false).apply {
            connection = this
            setCallerDisplayName(call.title, TelecomManager.PRESENTATION_ALLOWED)
            setAddress(request.address, TelecomManager.PRESENTATION_ALLOWED)
            setDialing()
            val accepted = this
            main.post {
                if (outgoing?.id != call.id || connection !== accepted) return@post
                val ctx = context
                if (ctx == null || CallManager.phase.live || CallManager.closing) {
                    failOutgoing(call.id)
                    return@post
                }
                CallManager.startFromTelecom(ctx, call.key, call.title, call.hub)
            }
        }
    }

    internal fun incomingFailed(request: ConnectionRequest) {
        request.extras?.getString(EXTRA_ID)?.let { respond(it, Response.Unavailable) }
    }

    internal fun outgoingFailed(request: ConnectionRequest) {
        request.address?.schemeSpecificPart?.let(::failOutgoing)
    }

    private fun failOutgoing(id: String) {
        val failed = outgoing?.takeIf { it.id == id } ?: return
        outgoing = null
        connection?.takeIf { it.id == id }?.finish(DisconnectCause.ERROR)
        CallManager.startFailed(failed.hub, failed.key, failed.title, "Android could not start the HIRD call.")
    }

    fun answer(ctx: Context, id: String): Boolean {
        val call = incoming?.takeIf { it.id == id } ?: return false
        val ringing = connection?.takeIf { it.id == id }
        if (ringing == null || CallManager.phase.live || CallManager.closing) {
            respond(id, Response.Unavailable)
            return false
        }
        answering = call
        incoming = null
        cancelRing()
        // Acknowledge the human answer to Telecom and reserve this exact invitation before
        // ICE gathering. The UI and the hub still wait for real WebRTC readiness.
        ringing.activate()
        call.hub.controller.send(CallWire.ANSWER, mapOf("id" to call.id))
        CallManager.startFromTelecom(ctx, "thread:${call.thread}", call.title, call.hub, call.id)
        return true
    }

    fun decline(id: String) = respond(id, Response.Decline)

    fun respond(id: String, response: Response) {
        val call = incoming?.takeIf { it.id == id } ?: return
        call.hub.controller.send("shell.dismissAgentCall", mapOf("id" to id, "action" to response.wire))
        withdraw(if (response == Response.Unavailable) DisconnectCause.ERROR else DisconnectCause.REJECTED)
    }

    private fun withdraw(cause: Int) {
        val id = incoming?.id
        incoming = null
        cancelRing()
        connection?.takeIf { it.id == id }?.finish(cause)
    }

    fun currentOutput(id: String): CallOutput? = connection?.takeIf { it.id == id }?.output

    fun useSpeaker(id: String, speaker: Boolean) {
        connection?.takeIf { it.id == id }?.chooseSpeaker(speaker)
    }

    fun phaseChanged(phase: CallPhase) {
        if (phase == CallPhase.Active) connection?.activate()
        else if (!phase.live && (answering != null || outgoing != null)) {
            connection?.finish(if (phase == CallPhase.Failed) DisconnectCause.ERROR else DisconnectCause.LOCAL)
            outgoing = null
            // If SDP failed before the start was forwarded, withdraw the still-pending
            // invitation. The hub ignores this once it already accepted the answer.
            answering?.let { call ->
                call.hub.controller.send("shell.dismissAgentCall", mapOf("id" to call.id, "action" to Response.Unavailable.wire))
            }
            answering = null
        }
    }

    private fun cancelRing() { context?.getSystemService(NotificationManager::class.java)?.cancel(RING_ID) }

    private fun showRing(id: String, silent: Boolean = false) {
        val ctx = context ?: return
        val call = incoming?.takeIf { it.id == id } ?: return
        val nm = ctx.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "Incoming agent calls", NotificationManager.IMPORTANCE_HIGH).apply {
            description = "VoIP calls from HIRD agents"
            setSound(RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE),
                AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE).build())
            enableVibration(true)
            lockscreenVisibility = Notification.VISIBILITY_PRIVATE
        })
        val open = CallActivity.pending(ctx, id, false, 43)
        val answer = CallActivity.pending(ctx, id, true, 44)
        val decline = PendingIntent.getBroadcast(ctx, 45, Intent(ctx, CallDeclineReceiver::class.java)
            .setData(Uri.fromParts("hird", id, null))
            .putExtra(EXTRA_ID, id), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val fullScreenAllowed = Build.VERSION.SDK_INT < 34 || nm.canUseFullScreenIntent()
        fun notification(callStyle: Boolean, fullScreen: Boolean): Notification {
            val b = Notification.Builder(ctx, CHANNEL)
                .setSmallIcon(R.drawable.ic_stat_hird)
                .setContentTitle(call.caller)
                .setContentText("${call.hub.name} · ${call.target} · ${call.reason}")
                .setSubText(call.hub.name)
                .setCategory(Notification.CATEGORY_CALL)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setContentIntent(open)
                .setOngoing(true)
                .setTimeoutAfter(call.ringMs)
            if (fullScreen) b.setFullScreenIntent(open, true)
            if (Build.VERSION.SDK_INT >= 31 && callStyle) {
                b.setStyle(Notification.CallStyle.forIncomingCall(Person.Builder().setName(call.caller).setImportant(true).build(), decline, answer))
            } else {
                b.addAction(Notification.Action.Builder(null, "Decline", decline).build())
                b.addAction(Notification.Action.Builder(null, "Answer", answer).build())
            }
            if (silent) b.setOnlyAlertOnce(true)
            return b.build().apply { if (!silent) flags = flags or Notification.FLAG_INSISTENT }
        }
        // Incoming calls have no foreground microphone service yet. CallStyle requires
        // a full-screen intent in this situation; use ordinary controls without it.
        runCatching { nm.notify(RING_ID, notification(callStyle = fullScreenAllowed, fullScreen = fullScreenAllowed)) }
            .recoverCatching { nm.notify(RING_ID, notification(callStyle = false, fullScreen = false)) }
            .onFailure {
                android.util.Log.w("HIRD", "Could not notify incoming call", it)
                respond(id, Response.Unavailable)
            }
    }

    class HirdConnection(val id: String, private val inbound: Boolean) : Connection() {
        init {
            connectionProperties = PROPERTY_SELF_MANAGED
            setAudioModeIsVoip(true)
        }
        private val routes = CallRouteSelection()
        private var endpoints: List<CallEndpoint> = emptyList()
        private var legacyRoutes = 0
        var output: CallOutput? = null
            private set

        // Activate on incoming Answer or outgoing media readiness. Wait for current and available
        // endpoints, which Android may publish before or after the ACTIVE transition.
        fun activate() {
            if (state != STATE_ACTIVE) setActive()
            routes.activate()
            applyRouteChoice()
        }

        fun chooseSpeaker(speaker: Boolean) {
            routes.choose(speaker)
            applyRouteChoice()
        }

        override fun onAvailableCallEndpointsChanged(availableEndpoints: List<CallEndpoint>) {
            val snapshot = availableEndpoints.toList()
            main.post {
                if (connection !== this || Build.VERSION.SDK_INT < 34) return@post
                endpoints = snapshot
                applyRouteChoice()
            }
        }

        override fun onCallEndpointChanged(callEndpoint: CallEndpoint) {
            main.post {
                if (connection !== this || Build.VERSION.SDK_INT < 34) return@post
                publishOutput(endpointOutput(callEndpoint))
                applyRouteChoice()
            }
        }

        @Suppress("DEPRECATION")
        override fun onCallAudioStateChanged(state: CallAudioState) {
            main.post {
                if (connection !== this || Build.VERSION.SDK_INT >= 34) return@post
                legacyRoutes = state.supportedRouteMask
                publishOutput(legacyOutput(state.route))
                applyRouteChoice()
            }
        }

        private fun publishOutput(route: CallOutput?) {
            output = route
            CallManager.telecomOutputChanged(id, route)
        }

        @Suppress("DEPRECATION")
        private fun applyRouteChoice() {
            if (connection !== this || state != STATE_ACTIVE) return
            val available = if (Build.VERSION.SDK_INT >= 34) endpoints.mapNotNull(::endpointOutput)
                else listOf(CallAudioState.ROUTE_WIRED_HEADSET, CallAudioState.ROUTE_BLUETOOTH,
                    CallAudioState.ROUTE_EARPIECE, CallAudioState.ROUTE_SPEAKER)
                    .filter { legacyRoutes and it != 0 }.mapNotNull(::legacyOutput)
            val choice = routes.next(available, output) ?: return
            val ctx = context ?: return
            fun unavailable() {
                if (connection !== this) return
                android.util.Log.w("hird-call", "Telecom could not select ${choice.output}")
                if (choice.explicit) Toast.makeText(ctx, "Android could not switch the call's audio output.", Toast.LENGTH_SHORT).show()
            }
            runCatching {
                if (Build.VERSION.SDK_INT >= 34) {
                    val endpoint = endpoints.firstOrNull { endpointOutput(it) == choice.output }
                    if (endpoint == null) unavailable()
                    else requestCallEndpointChange(endpoint, ctx.mainExecutor,
                        object : OutcomeReceiver<Void, CallEndpointException> {
                            override fun onResult(result: Void?) {} // actual endpoint callback confirms the route
                            override fun onError(error: CallEndpointException) { unavailable() }
                        })
                } else {
                    val route = when (choice.output) {
                        CallOutput.Earpiece -> CallAudioState.ROUTE_EARPIECE
                        CallOutput.Speaker -> CallAudioState.ROUTE_SPEAKER
                        CallOutput.Wired, CallOutput.Usb -> CallAudioState.ROUTE_WIRED_HEADSET
                        CallOutput.Bluetooth -> CallAudioState.ROUTE_BLUETOOTH
                    }
                    if (legacyRoutes and route == 0) unavailable() else setAudioRoute(route)
                }
            }.onFailure { unavailable() }
        }

        private fun endpointOutput(endpoint: CallEndpoint): CallOutput? = when (endpoint.endpointType) {
            CallEndpoint.TYPE_EARPIECE -> CallOutput.Earpiece
            CallEndpoint.TYPE_SPEAKER -> CallOutput.Speaker
            CallEndpoint.TYPE_WIRED_HEADSET -> CallOutput.Wired
            CallEndpoint.TYPE_BLUETOOTH -> CallOutput.Bluetooth
            else -> null
        }

        private fun legacyOutput(route: Int): CallOutput? = when (route) {
            CallAudioState.ROUTE_EARPIECE -> CallOutput.Earpiece
            CallAudioState.ROUTE_SPEAKER -> CallOutput.Speaker
            CallAudioState.ROUTE_WIRED_HEADSET -> CallOutput.Wired
            CallAudioState.ROUTE_BLUETOOTH -> CallOutput.Bluetooth
            else -> null
        }

        override fun onShowIncomingCallUi() { main.post { if (inbound) showRing(id) } }
        override fun onAnswer() { main.post {
            val ctx = context ?: return@post
            if (incoming?.id != id) return@post
            val options = if (Build.VERSION.SDK_INT >= 34) ActivityOptions.makeBasic()
                .setPendingIntentBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
                .toBundle() else null
            // Keep the notification available as an in-app answer path if Telecom
            // cannot open the activity on this device or lock-screen configuration.
            runCatching { CallActivity.pending(ctx, id, true, 44).send(ctx, 0, null, null, null, null, options) }
        } }
        override fun onAnswer(videoState: Int) = onAnswer()
        override fun onReject() { main.post { decline(id) } }
        override fun onSilence() { main.post { if (incoming?.id == id) showRing(id, silent = true) } }
        override fun onDisconnect() { main.post {
            if (incoming?.id == id) decline(id)
            else if (connection === this) {
                if (!inbound && !CallManager.phase.live && !CallManager.closing) {
                    failOutgoing(id)
                } else CallManager.telecomDisconnected()
            }
        } }
        override fun onAbort() = onDisconnect()
        fun finish(cause: Int) {
            setDisconnected(DisconnectCause(cause))
            destroy()
            if (connection === this) connection = null
        }
    }

    class CallDeclineReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            intent.getStringExtra(EXTRA_ID)?.let(::decline)
        }
    }
}

/** Telecom binds this service; it does not expose an app-defined listener. */
class HirdConnectionService : ConnectionService() {
    override fun onCreateIncomingConnection(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest): Connection =
        TelecomCalls.createIncoming(request)
    override fun onCreateOutgoingConnection(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest): Connection =
        TelecomCalls.createOutgoing(request)
    override fun onCreateIncomingConnectionFailed(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest) =
        TelecomCalls.incomingFailed(request)
    override fun onCreateOutgoingConnectionFailed(connectionManagerPhoneAccount: PhoneAccountHandle?, request: ConnectionRequest) =
        TelecomCalls.outgoingFailed(request)
}
