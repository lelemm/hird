package dev.hird.android.notify

import android.Manifest
import android.app.Activity
import android.app.ActivityOptions
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.net.Uri
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.style.TextAlign
import dev.hird.android.core.CallConsent
import dev.hird.android.core.CallManager
import dev.hird.android.core.CallPhase
import dev.hird.android.core.CallOutput
import dev.hird.android.core.HirdRuntime
import dev.hird.android.MainActivity
import dev.hird.android.ui.*

/** Call UI independent of the chat activity, including when the phone is locked. */
class CallActivity : ComponentActivity() {
    private var requestedId by mutableStateOf<String?>(null)
    private var pendingAnswer: String? = null
    private var resumed = false
    private var failure by mutableStateOf<String?>(null)
    private var consentId by mutableStateOf<String?>(null)
    private var permissionId: String? = null
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val id = permissionId.also { permissionId = null } ?: return@registerForActivityResult
        if (requestedId != id) return@registerForActivityResult
        if (granted) requestAnswer(id) else {
            failure = "HIRD needs microphone access for a call. Allow it in the app’s settings."
            TelecomCalls.respond(id, TelecomCalls.Response.Unavailable)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        permissionId = savedInstanceState?.getString("permissionId")
        consentId = savedInstanceState?.getString("consentId")
        pendingAnswer = savedInstanceState?.getString("pendingAnswer")
        failure = savedInstanceState?.getString("failure")
        readIntent(intent)
        setContent { Screen() }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        failure = null
        readIntent(intent)
    }

    private fun readIntent(intent: Intent) {
        requestedId = intent.getStringExtra(ID)
        if (pendingAnswer != requestedId) pendingAnswer = null
        if (intent.getBooleanExtra(ANSWER, false)) {
            intent.removeExtra(ANSWER)
            requestedId?.let(::requestAnswer)
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString("permissionId", permissionId)
        outState.putString("consentId", consentId)
        outState.putString("pendingAnswer", pendingAnswer)
        outState.putString("failure", failure)
        super.onSaveInstanceState(outState)
    }

    override fun onPostResume() {
        super.onPostResume()
        resumed = true
        pendingAnswer?.let(::requestAnswer)
    }

    override fun onPause() {
        resumed = false
        super.onPause()
    }

    // The notification or a permission result may arrive before the activity is visible.
    // Start the microphone service only from this resumed, user-initiated path.
    private fun requestAnswer(id: String) {
        requestedId = id
        pendingAnswer = if (resumed) null else id
        if (resumed) answer(id)
    }

    private fun consent(): CallConsent {
        val prefs = getSharedPreferences("hird.call", MODE_PRIVATE)
        return CallConsent({ prefs.getBoolean(it, false) }, { k, v -> prefs.edit().putBoolean(k, v).apply() })
    }

    private fun answer(id: String) {
        if (TelecomCalls.activeId == id) return
        if (TelecomCalls.incoming?.id != id) {
            failure = "This call is no longer ringing."
            return
        }
        if (consent().needed()) { consentId = id; return }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            if (!TelecomCalls.answer(this, id)) failure = "Android could not answer this call."
        } else if (permissionId == null) {
            permissionId = id
            permission.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    /** Voluntary navigation to the exact calling hub/thread; never affects media. */
    private fun openChat() {
        val thread = CallManager.key?.removePrefix("thread:")
        startActivity(Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(Notifier.EXTRA_HUB, CallManager.hubKey)
            .putExtra(Notifier.EXTRA_OPEN, thread))
        finish()
    }

    @Composable
    private fun Screen() {
        val incoming = TelecomCalls.incoming?.takeIf { requestedId == null || requestedId == it.id }
        val live = CallManager.phase.live
        val matchingCall = requestedId == null || requestedId == CallManager.incomingId || live
        val rt = incoming?.hub ?: CallManager.hubKey?.takeIf { matchingCall }?.let { HirdRuntime.running[it] }
        BackHandler(enabled = live && incoming == null) { openChat() }
        val error = failure ?: CallManager.error?.takeIf { matchingCall && !CallManager.dismissed }
        LaunchedEffect(incoming, live, CallManager.closing, error) {
            if (incoming == null && !live && !CallManager.closing && error == null && pendingAnswer == null) {
                if (permissionId != null || consentId != null) failure = "This call is no longer ringing."
                else finish()
            }
        }
        HirdTheme(rt?.store?.view("shell"), rt?.store?.view("designMetrics")) {
            val colors = LocalHird.current
            val type = LocalType.current
            val metrics = LocalMetrics.current
            Column(Modifier.fillMaxSize().background(colors.canvas).systemBarsPadding()
                .padding(horizontal = metrics.gutter), horizontalAlignment = Alignment.CenterHorizontally) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    if (live && incoming == null) dev.hird.android.ui.IconButton(YIcon.ChevronDown, "Minimize call and open chat") { openChat() }
                    else Spacer(Modifier.width(metrics.touch))
                    Text(rt?.name ?: "HIRD", color = colors.accent, style = type.heading,
                        modifier = Modifier.weight(1f), textAlign = TextAlign.Center, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Spacer(Modifier.width(metrics.touch))
                }
                Column(
                    if (live && incoming == null) Modifier.fillMaxWidth()
                    else Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(metrics.xs),
                ) {
                    Text(incoming?.title?.ifBlank { incoming.thread } ?: CallManager.title.takeIf { matchingCall && it.isNotBlank() } ?: "Voice call",
                        color = colors.text, style = type.title, textAlign = TextAlign.Center,
                        maxLines = if (live) 3 else Int.MAX_VALUE, overflow = TextOverflow.Ellipsis)
                    val identity = listOfNotNull(incoming?.agent ?: TelecomCalls.activeAgent, incoming?.target ?: TelecomCalls.activeTarget)
                        .filter { it.isNotBlank() }.joinToString(" · ")
                    if (identity.isNotBlank()) Text(identity, color = colors.muted, style = type.small, textAlign = TextAlign.Center)
                    (incoming?.thread ?: TelecomCalls.activeThread)?.let { thread ->
                        Text(thread, color = colors.muted, style = type.monoSmall, textAlign = TextAlign.Center,
                            maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                        Text(incoming?.reason ?: when {
                            CallManager.reconnecting -> "Reconnecting…"
                            CallManager.phase == CallPhase.Active -> "Connected"
                            live -> "Connecting…"
                            else -> error ?: "Call ended"
                        }, color = if (CallManager.phase == CallPhase.Active && !CallManager.reconnecting) colors.success else colors.text,
                            style = type.ui, textAlign = TextAlign.Center)
                        CallManager.startedAt?.takeIf { live }?.let { Clock(it) }
                    }
                }
                if (incoming != null) {
                    Text("Call me back in", color = colors.muted, style = type.ui)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                        for ((label, response) in listOf(
                            "15 min" to TelecomCalls.Response.CallBackIn15Minutes,
                            "30 min" to TelecomCalls.Response.CallBackIn30Minutes,
                            "1 hour" to TelecomCalls.Response.CallBackIn60Minutes,
                        )) {
                            OutlinedButton(onClick = { TelecomCalls.respond(incoming.id, response); finish() }) { Text(label) }
                        }
                    }
                    TextButton(onClick = {
                        TelecomCalls.respond(incoming.id, TelecomCalls.Response.UserWillCallBackLater)
                        finish()
                    }) { Text("I’ll call back later") }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                        CallAction(YIcon.PhoneEnd, "Decline", colors.failure, Color.White) { TelecomCalls.decline(incoming.id); finish() }
                        CallAction(YIcon.Phone, "Answer", colors.success, colors.canvas) { requestAnswer(incoming.id) }
                    }
                } else if (live) {
                    Spacer(Modifier.height(metrics.m))
                    Column(Modifier.fillMaxWidth().weight(1f).clip(androidx.compose.foundation.shape.RoundedCornerShape(metrics.controlRadius))
                        .background(colors.panel).padding(metrics.m)) {
                        Text("Call transcript", color = colors.muted, style = type.rowTitle)
                        Spacer(Modifier.height(metrics.s))
                        if (CallManager.lines.isEmpty()) {
                            Text("The conversation will appear here as you talk.", color = colors.muted, style = type.ui)
                        } else CallLines(CallManager.lines, Modifier.fillMaxWidth().weight(1f))
                    }
                    Spacer(Modifier.height(metrics.m))
                    val muted = CallManager.muted
                    val output = CallManager.output
                    val speaker = output == CallOutput.Speaker
                    val routeIcon = when (output) {
                        CallOutput.Earpiece -> YIcon.Ear
                        CallOutput.Wired, CallOutput.Usb, CallOutput.Bluetooth -> YIcon.Headphones
                        else -> YIcon.Speaker
                    }
                    val routeLabel = when (output) {
                        CallOutput.Earpiece -> "Earpiece"
                        CallOutput.Wired, CallOutput.Usb, CallOutput.Bluetooth -> "Headset"
                        CallOutput.Speaker -> "Speaker"
                        null -> "Audio"
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly, verticalAlignment = Alignment.Top) {
                        CallAction(if (muted) YIcon.MicOff else YIcon.Mic, if (muted) "Unmute" else "Mute",
                            if (muted) colors.accent else colors.input, if (muted) colors.onAccent else colors.text) { CallManager.mute(!muted) }
                        CallAction(routeIcon, routeLabel, if (speaker) colors.accent else colors.input,
                            if (speaker) colors.onAccent else colors.text,
                            description = if (speaker) "Switch to earpiece or headset" else "Switch to speaker") { CallManager.useSpeaker(!speaker) }
                        CallAction(YIcon.PhoneEnd, "End call", colors.failure, Color.White) { CallManager.end(); finish() }
                    }
                } else {
                    if (failure == null && error != null && rt != null) {
                        TextButton(onClick = { openChat() }) { Text("Open chat") }
                    }
                    Button(onClick = { if (failure == null) CallManager.dismiss(); finish() }) { Text("Close") }
                }
                Spacer(Modifier.height(metrics.m))
            }
            if (incoming != null && consentId == incoming.id) AlertDialog(onDismissRequest = { consentId = null },
                title = { Text("Talk with this agent") },
                text = { Text("The agent can work in this thread while you talk. The call uses your plan’s voice quota.") },
                confirmButton = { TextButton(onClick = { consent().give(); consentId = null; requestAnswer(incoming.id) }) { Text("Continue") } },
                dismissButton = { TextButton(onClick = { consentId = null; TelecomCalls.decline(incoming.id) }) { Text("Decline") } })
        }
    }

    companion object {
        private const val ID = "incomingId"
        private const val ANSWER = "answer"
        private fun intent(context: Context, id: String?, answer: Boolean) = Intent(context, CallActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .setData(id?.let { Uri.fromParts("hird", it, null) })
            .putExtra(ID, id).putExtra(ANSWER, answer)
        fun open(context: Context, id: String? = null, answer: Boolean = false) {
            val launch = intent(context, id, answer)
            // A banner tap is navigation inside the existing activity stack, not a new task
            // launch. NEW_TASK can otherwise restore a finishing call activity at the task root.
            if (context is Activity) launch.flags = Intent.FLAG_ACTIVITY_SINGLE_TOP
            context.startActivity(launch)
        }
        fun pending(context: Context, id: String?, answer: Boolean, code: Int): PendingIntent {
            val options = if (Build.VERSION.SDK_INT >= 35) ActivityOptions.makeBasic()
                .setPendingIntentCreatorBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
                .toBundle() else null
            return PendingIntent.getActivity(context, code, intent(context, id, answer), PendingIntent.FLAG_IMMUTABLE, options)
        }
    }
}


/** Circular touch targets with visible labels and TalkBack descriptions. */
@Composable
private fun CallAction(icon: YIcon, label: String, fill: Color, tint: Color, description: String = label, onClick: () -> Unit) {
    val metrics = LocalMetrics.current
    Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(metrics.xs)) {
        Box(Modifier.size(metrics.touch + metrics.s).clip(CircleShape).background(fill)
            .clickable(onClickLabel = description, onClick = onClick).semantics { contentDescription = description },
            contentAlignment = Alignment.Center) {
            Icon(icon, tint, size = metrics.icon + metrics.s)
        }
        Text(label, color = LocalHird.current.text, style = LocalType.current.small)
    }
}
