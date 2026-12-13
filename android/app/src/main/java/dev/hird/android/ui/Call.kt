package dev.hird.android.ui

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.SystemClock
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.platform.LocalDensity
import dev.hird.android.core.CallFollow
import dev.hird.android.core.CallLine
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.unit.dp
import dev.hird.android.core.CallConsent
import dev.hird.android.core.CallFrame
import dev.hird.android.core.CallManager
import dev.hird.android.core.CallPhase
import dev.hird.android.core.CallTime
import dev.hird.android.core.CallWire
import dev.hird.android.core.get
import dev.hird.android.core.flag
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonObject

/** The open thread's title, for the call's notification and bar. */
val LocalThreadTitle = compositionLocalOf { "" }

private fun consent(context: Context): CallConsent {
    val prefs = context.getSharedPreferences("hird.call", Context.MODE_PRIVATE)
    return CallConsent({ prefs.getBoolean(it, false) }, { k, v -> prefs.edit().putBoolean(k, v).apply() })
}

/**
 * The call button in the composer's button row, beside the mic (docs/07-ui.md#voice-calls-on-android):
 * shown only when the composer has `call` (the thread's `voiceCall` capability), never by
 * provider. A tap asks for consent the first time, then the microphone, then calls; during this
 * thread's call it hangs up.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CallButton(composer: JsonObject, key: String, editable: Boolean) {
    if (!CallWire.offered(composer)) return
    val c = LocalHird.current
    val context = LocalContext.current
    val title = LocalThreadTitle.current
    val frame = CallFrame.of(composer[CallWire.VIEW] as? JsonObject)
    val ours = CallManager.phase.live && CallManager.key == key && CallManager.hubKey == dev.hird.android.core.HirdRuntime.selectedKey
    val elsewhere = CallManager.phase.live && !ours
    var asking by remember { mutableStateOf(false) }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) CallManager.start(context, key, title)
        else android.widget.Toast.makeText(context, "HIRD needs the microphone for a call. Allow it in the app's settings.", android.widget.Toast.LENGTH_LONG).show()
    }
    fun call() {
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) CallManager.start(context, key, title)
        else permission.launch(Manifest.permission.RECORD_AUDIO)
    }
    val enabled = ours || (editable && frame.enabled && !elsewhere && !CallManager.closing)
    val description = when {
        ours -> "End the call"
        elsewhere -> "Another call is running"
        CallManager.closing -> "Ending the call"
        !frame.enabled -> frame.detail ?: "Call this thread"
        composer[CallWire.VIEW]["resumable"].flag() -> "Resume voice call"
        else -> "Call this thread: talk, and the agent works here"
    }
    Box(
        Modifier.size(44.dp).clip(RoundedCornerShape(6.dp))
            .clickable(enabled = enabled, onClickLabel = description) {
                when {
                    ours -> CallManager.end()
                    consent(context).needed() -> asking = true
                    else -> call()
                }
            }
            .semantics { contentDescription = description }
            .alpha(if (enabled) 1f else 0.4f),
        contentAlignment = Alignment.Center,
    ) {
        Icon(YIcon.Phone, if (ours) c.failure else c.text, size = 19.dp, strokeWidth = 1.8f)
    }
    if (asking) {
        val type = LocalType.current
        val state = rememberModalBottomSheetState(skipPartiallyExpanded = true)
        ModalBottomSheet(onDismissRequest = { asking = false }, sheetState = state, containerColor = c.raised, contentColor = c.text,
            tonalElevation = 0.dp, scrimColor = Color.Black.copy(alpha = 0.45f)) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp).padding(bottom = 24.dp)) {
                T("Talk with this thread", type.title)
                Spacer(Modifier.height(10.dp))
                T("The agent works in this thread while you talk: what you ask for runs here as ordinary turns, with this thread's approvals.", type.ui)
                Spacer(Modifier.height(6.dp))
                T("The call's voice uses your plan's quota.", type.ui, c.muted)
                Spacer(Modifier.height(18.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Spacer(Modifier.weight(1f))
                    TextAction("Not now") { asking = false }
                    Spacer(Modifier.width(8.dp))
                    PrimaryButton("Call") { consent(context).give(); asking = false; call() }
                }
            }
        }
    }
}

/** A single compact banner at the top of the app, even outside the call's hub or thread. */
@Composable
fun CallBanner() {
    val phase = CallManager.phase
    if (!phase.live) return CallErrorBar()
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val context = LocalContext.current
    Row(
        Modifier.fillMaxWidth().background(c.input)
            .clickable(onClickLabel = "Return to call") { dev.hird.android.notify.CallActivity.open(context) }
            .heightIn(min = metrics.touch).padding(horizontal = metrics.gutter, vertical = metrics.xs),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(metrics.s),
    ) {
        val tint = if (phase == CallPhase.Active && !CallManager.reconnecting) c.success else c.muted
        Icon(YIcon.Phone, tint, size = metrics.icon)
        Column(Modifier.weight(1f)) {
            val label = when {
                CallManager.reconnecting -> "Reconnecting…"
                phase == CallPhase.Active -> if (CallManager.muted) "In a call · muted" else "In a call"
                else -> "Connecting…"
            }
            T(label, type.rowTitle, tint, maxLines = 1)
            val hub = CallManager.hubName?.takeIf { CallManager.hubKey != dev.hird.android.core.HirdRuntime.selectedKey }
            T(listOfNotNull(hub, CallManager.title.ifBlank { "Voice call" }).joinToString(" · "), type.small, c.muted, maxLines = 1)
        }
        CallManager.startedAt?.let { Clock(it) }
        Icon(YIcon.ChevronUp, tint, size = metrics.icon)
    }
}

/** A failure still reaches the user after minimizing a call or switching hubs. */
@Composable
private fun CallErrorBar() {
    val context = LocalContext.current
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Row(Modifier.fillMaxWidth().padding(horizontal = metrics.gutter, vertical = metrics.xs)
        .clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(metrics.s),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(metrics.s)) {
        Icon(YIcon.Phone, c.failure, size = metrics.icon)
        T(CallManager.error ?: "The call failed.", LocalType.current.ui, c.failure, maxLines = 2,
            modifier = Modifier.weight(1f).clickable(onClickLabel = "Call details") {
                dev.hird.android.notify.CallActivity.open(context)
            })
        TextAction("Dismiss") { CallManager.dismiss() }
    }
}

/**
 * The call's transcript lines, each in full (wrapped, never ellipsized), in a scroll of their
 * own that follows the newest line until the user scrolls up ([CallFollow]). [onOverflow] says
 * whether they no longer fit.
 */
@Composable
internal fun CallLines(lines: List<CallLine>, modifier: Modifier) {
    val c = LocalHird.current
    val type = LocalType.current
    val scroll = rememberScrollState()
    val slack = with(LocalDensity.current) { LocalMetrics.current.s.roundToPx() }
    var following by remember { mutableStateOf(true) }
    LaunchedEffect(scroll) {
        var prev = CallFollow.Pos(scroll.value, scroll.maxValue)
        snapshotFlow { CallFollow.Pos(scroll.value, scroll.maxValue) }.collect { now ->
            following = CallFollow.next(following, prev, now, slack)
            prev = now
        }
    }
    LaunchedEffect(scroll.maxValue, following) { if (following) scroll.scrollTo(scroll.maxValue) }
    Column(modifier.verticalScroll(scroll), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        for (l in lines) T((if (l.user) "You: " else "Agent: ") + l.text,
            if (l.final) type.prose else type.prose.copy(fontStyle = FontStyle.Italic), if (l.user) c.text else c.muted)
    }
}

/** The call's elapsed time, redrawn once a second only while shown. */
@Composable
internal fun Clock(startedAt: Long) {
    var now by remember { mutableLongStateOf(SystemClock.elapsedRealtime()) }
    LaunchedEffect(startedAt) {
        while (true) {
            now = SystemClock.elapsedRealtime()
            delay(1000 - (now - startedAt) % 1000)
        }
    }
    T(CallTime.elapsed(now - startedAt), LocalType.current.ui, LocalHird.current.muted)
}
