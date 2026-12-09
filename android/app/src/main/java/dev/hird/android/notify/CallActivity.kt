package dev.hird.android.notify

import android.Manifest
import android.app.ActivityOptions
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.net.Uri
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.hird.android.core.CallConsent
import dev.hird.android.core.CallManager
import dev.hird.android.core.CallPhase
import dev.hird.android.core.CallTime
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.get
import dev.hird.android.core.text
import dev.hird.android.ui.HirdColors
import kotlinx.coroutines.delay

/** Call UI independent of the chat activity, including when the phone is locked. */
class CallActivity : ComponentActivity() {
    private var requestedId by mutableStateOf<String?>(null)
    private var autoAnswer by mutableStateOf(false)
    private var consentId by mutableStateOf<String?>(null)
    private var permissionId: String? = null
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val id = permissionId.also { permissionId = null } ?: return@registerForActivityResult
        if (granted) TelecomCalls.answer(this, id) else TelecomCalls.respond(id, TelecomCalls.Response.Unavailable)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        readIntent(intent)
        setContent { Screen() }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        readIntent(intent)
    }

    private fun readIntent(intent: Intent) {
        requestedId = intent.getStringExtra(ID)
        autoAnswer = intent.getBooleanExtra(ANSWER, false)
    }

    private fun consent(): CallConsent {
        val prefs = getSharedPreferences("hird.call", MODE_PRIVATE)
        return CallConsent({ prefs.getBoolean(it, false) }, { k, v -> prefs.edit().putBoolean(k, v).apply() })
    }

    private fun answer(id: String) {
        if (TelecomCalls.incoming?.id != id) return
        if (consent().needed()) { consentId = id; return }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) TelecomCalls.answer(this, id)
        else { permissionId = id; permission.launch(Manifest.permission.RECORD_AUDIO) }
    }

    @Composable
    private fun Screen() {
        val incoming = TelecomCalls.incoming?.takeIf { requestedId == null || requestedId == it.id }
        val live = CallManager.phase.live
        val rt = incoming?.hub ?: CallManager.hubKey?.let { HirdRuntime.running[it] }
        val shell = rt?.store?.view("shell")
        val systemDark = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        val colors = HirdColors.of(shell["theme"].text, shell["customPalette"], systemDark)
        LaunchedEffect(autoAnswer, incoming?.id) {
            if (autoAnswer && incoming != null) {
                autoAnswer = false
                answer(incoming.id)
            }
        }
        LaunchedEffect(incoming, live, CallManager.closing, CallManager.error) {
            if (incoming == null && !live && !CallManager.closing && CallManager.error == null) finish()
        }
        MaterialTheme(colorScheme = if (colors.dark) darkColorScheme() else lightColorScheme()) {
            Column(Modifier.fillMaxSize().background(colors.canvas).systemBarsPadding().padding(28.dp),
                horizontalAlignment = Alignment.CenterHorizontally) {
                Column(
                    Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Spacer(Modifier.height(32.dp))
                    Text(rt?.name ?: "HIRD", color = colors.accent, fontSize = 22.sp)
                    Spacer(Modifier.height(24.dp))
                    Text(incoming?.title?.ifBlank { incoming.thread } ?: CallManager.title.ifBlank { "Voice call" },
                        color = colors.text, fontSize = 30.sp, textAlign = TextAlign.Center)
                    Text(listOfNotNull(incoming?.agent ?: TelecomCalls.activeAgent, incoming?.target ?: TelecomCalls.activeTarget).filter { it.isNotBlank() }.joinToString(" · "),
                        color = colors.muted, fontSize = 16.sp)
                    (incoming?.thread ?: TelecomCalls.activeThread)?.let { thread ->
                        Spacer(Modifier.height(6.dp))
                        Text(thread, color = colors.muted, fontSize = 12.sp, textAlign = TextAlign.Center)
                    }
                    Spacer(Modifier.height(12.dp))
                    Text(incoming?.reason ?: when (CallManager.phase) {
                        CallPhase.Active -> "Connected"
                        else -> CallManager.error ?: if (live) "Connecting…" else "Call ended"
                    }, color = colors.text, textAlign = TextAlign.Center)
                    CallManager.startedAt?.takeIf { live }?.let { started ->
                        var now by remember(started) { mutableLongStateOf(SystemClock.elapsedRealtime()) }
                        LaunchedEffect(started) {
                            while (true) {
                                now = SystemClock.elapsedRealtime()
                                delay(1000 - (now - started) % 1000)
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        Text(CallTime.elapsed(now - started), color = colors.muted, fontSize = 20.sp)
                    }
                }
                if (incoming != null) {
                    Text("Call me back in", color = colors.muted)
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
                        Button(onClick = { TelecomCalls.decline(incoming.id); finish() },
                            colors = ButtonDefaults.buttonColors(containerColor = colors.failure)) { Text("Decline") }
                        Button(onClick = { answer(incoming.id) },
                            colors = ButtonDefaults.buttonColors(containerColor = colors.success)) { Text("Answer") }
                    }
                } else if (live) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                        Button(onClick = { CallManager.mute(!CallManager.muted) }) { Text(if (CallManager.muted) "Unmute" else "Mute") }
                        Button(onClick = { CallManager.useSpeaker(!CallManager.speaker) }) { Text(if (CallManager.speaker) "Earpiece" else "Speaker") }
                    }
                    Spacer(Modifier.height(24.dp))
                    Button(onClick = { CallManager.end(); finish() }, colors = ButtonDefaults.buttonColors(containerColor = colors.failure)) { Text("End call") }
                } else {
                    Button(onClick = { CallManager.dismiss(); finish() }) { Text("Close") }
                }
                Spacer(Modifier.height(24.dp))
            }
            if (incoming != null && consentId == incoming.id) AlertDialog(onDismissRequest = { consentId = null },
                title = { Text("Talk with this agent") },
                text = { Text("The agent can work in this thread while you talk. The call uses your plan’s voice quota.") },
                confirmButton = { TextButton(onClick = { consent().give(); consentId = null; answer(incoming.id) }) { Text("Continue") } },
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
            context.startActivity(intent(context, id, answer))
        }
        fun pending(context: Context, id: String?, answer: Boolean, code: Int): PendingIntent {
            val options = if (Build.VERSION.SDK_INT >= 35) ActivityOptions.makeBasic()
                .setPendingIntentCreatorBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
                .toBundle() else null
            return PendingIntent.getActivity(context, code, intent(context, id, answer), PendingIntent.FLAG_IMMUTABLE, options)
        }
    }
}
