package dev.hird.android.ui

import android.Manifest.permission.CAMERA
import android.Manifest.permission.RECORD_AUDIO
import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.os.PersistableBundle
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import dev.hird.android.core.*
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

private data class TeamsSession(val id: JsonObject, val stream: Long?, val generation: String?) {
    fun payload(vararg fields: Pair<String, Any?>): Map<String, Any?> =
        mapOf("id" to id, "stream" to stream) + fields

    companion object {
        fun from(d: JsonElement): TeamsSession? {
            val id = d["selected"].obj ?: return null
            val stream = d["stream"].long
            return TeamsSession(id, stream, d["teamsGeneration"].text)
        }
    }
}

private data class TeamsPermissionRequest(val session: TeamsSession, val epoch: Long) {
    fun isCurrent(session: TeamsSession): Boolean =
        this.session == session && HirdRuntime.shown && epoch == HirdRuntime.teamsPermissionEpoch
}

@Composable
internal fun TeamsOptions(d: JsonElement, send: SendDesktop) {
    val session = TeamsSession.from(d) ?: return
    val mode = d["teamsMode"].text ?: return
    val c = LocalHird.current
    val m = LocalMetrics.current
    val context = LocalContext.current
    val canCall = d["teamsCallsAvailable"].flag()
    val consent = d["teamsLocalConsent"].flag()
    var pending by remember { mutableStateOf<TeamsPermissionRequest?>(null) }
    var error by remember(session) { mutableStateOf<String?>(null) }
    val requestMic = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (!consent && pending?.isCurrent(session) == true) {
            if (granted && context.checkSelfPermission(RECORD_AUDIO) == PERMISSION_GRANTED) {
                send("desktop.teamsConsent", session.payload("granted" to true))
            }
            else error = "Microphone permission is required to use this device for Teams calls."
        }
        pending = null
    }

    T("Teams media", LocalType.current.title)
    Column(Modifier.selectableGroup()) {
        for ((value, label) in listOf(
            "off" to "Off",
            "observe" to "Observe Teams media offer",
            "calls" to "Use this device for Teams calls (experimental)",
        )) {
            val enabled = pending == null && (value != "calls" || canCall)
            Row(
                Modifier.fillMaxWidth().heightIn(min = m.touch).selectable(selected = mode == value, enabled = enabled, role = Role.RadioButton) {
                    if (value != mode) send("desktop.teamsMode", session.payload("mode" to value))
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RadioButton(selected = mode == value, onClick = null, enabled = enabled)
                T(label, modifier = Modifier.padding(start = m.s))
            }
        }
    }
    Row(
        Modifier.fillMaxWidth().heightIn(min = m.touch)
            .toggleable(value = consent, enabled = pending == null, role = Role.Switch) { granted ->
                error = null
                if (granted && context.checkSelfPermission(RECORD_AUDIO) != PERMISSION_GRANTED) {
                    pending = TeamsPermissionRequest(session, HirdRuntime.teamsPermissionEpoch)
                    requestMic.launch(RECORD_AUDIO)
                } else send("desktop.teamsConsent", session.payload("granted" to granted))
            },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        T("Allow Teams calls on this device", modifier = Modifier.weight(1f).padding(end = m.s))
        Switch(checked = consent, onCheckedChange = null, enabled = pending == null)
    }
    T("Applies on the next connection.", color = c.muted)
    d["teamsHelp"].text?.let { T(it, color = c.muted) }
    d["teamsStatus"].text?.let { T(it) }
    error?.let { T(it, color = c.failure) }
    d["teamsTrace"].text?.takeIf(String::isNotBlank)?.let { trace ->
        TextAction("Copy sanitized Teams trace") {
            val clip = ClipData.newPlainText("Teams media trace", trace)
            clip.description.extras = PersistableBundle().apply {
                putBoolean("android.content.extra.IS_SENSITIVE", true)
            }
            context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(clip)
        }
    }
}

@Composable
internal fun TeamsCallBar(d: JsonElement, send: SendDesktop, modifier: Modifier) {
    val session = TeamsSession.from(d)
    val generation = session?.generation
    val active = session?.stream != null && generation != null &&
        d["teamsLocalConsent"].flag() && d["teamsAudioActive"].flag()
    val context = LocalContext.current
    val c = LocalHird.current
    val m = LocalMetrics.current
    val muted = d["teamsMuted"].flag(true)
    val camera = d["teamsCamera"].flag()
    var pending by remember { mutableStateOf<TeamsPermissionRequest?>(null) }
    var denied by remember(session) { mutableStateOf(false) }
    val requestCamera = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (active && session != null && pending?.isCurrent(session) == true && !camera) {
            if (granted && context.checkSelfPermission(CAMERA) == PERMISSION_GRANTED) send("desktop.teamsCamera", session.payload("generation" to generation, "enabled" to true))
            else denied = true
        }
        pending = null
    }
    if (!active || session == null) return

    Column(modifier.background(c.panel.copy(alpha = .94f)).padding(horizontal = m.s)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton(if (muted) YIcon.MicOff else YIcon.Mic, if (muted) "Unmute Teams" else "Mute Teams",
                enabled = !muted || context.checkSelfPermission(RECORD_AUDIO) == PERMISSION_GRANTED) {
                send("desktop.teamsMute", session.payload("generation" to generation, "muted" to !muted))
            }
            TextAction(if (camera) "Turn camera off" else "Turn camera on", enabled = pending == null) {
                denied = false
                if (!camera && context.checkSelfPermission(CAMERA) != PERMISSION_GRANTED) {
                    pending = TeamsPermissionRequest(session, HirdRuntime.teamsPermissionEpoch)
                    requestCamera.launch(CAMERA)
                } else send("desktop.teamsCamera", session.payload("generation" to generation, "enabled" to !camera))
            }
        }
        if (denied) T("Camera permission was denied.", color = c.failure)
    }
}
