package dev.hird.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import dev.hird.android.core.*
import dev.hird.android.notify.TelecomCalls
import kotlinx.serialization.json.JsonElement

internal data class DesktopSound(val muted: Boolean, val activeRemote: Boolean, val remote: Boolean) {
    val playHere get() = !activeRemote && !muted

    companion object {
        const val STOPPED = "Desktop audio stopped."
        fun from(desktop: JsonElement): DesktopSound? {
            val audio = desktop["audio"].obj ?: return null
            return DesktopSound(audio["muted"].flag(true), audio["activeRemote"].flag(true), audio["remote"].flag())
        }
    }
}

/** Only the live, visible picture may request media focus. Calls can be on another hub. */
@Composable
internal fun desktopSoundStatus(store: ViewStore, stream: Long, sound: DesktopSound?, teamsAudio: Boolean): String? {
    if (sound?.playHere != true || store.stopped != null || store.status != null) return null
    if (!store.view("shell")["hub"]["reachable"].flag(true)) return null
    // A Teams call's audio on this device takes precedence (P728); playback resumes after it.
    if (teamsAudio) return "Desktop audio paused for Teams call"
    if (CallManager.phase.live || CallManager.closing || TelecomCalls.incoming != null ||
        TelecomCalls.activeId != null) return "Desktop audio paused for call"
    val app = LocalContext.current.applicationContext
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var unavailable by remember(store, stream) { mutableStateOf(false) }
    DisposableEffect(store, stream, lifecycle) {
        var playback: DesktopPlayback? = null
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> {
                    unavailable = false
                    playback = DesktopPlayback(app, store.playbackHandle) { unavailable = true }.also { it.start() }
                }
                Lifecycle.Event.ON_PAUSE -> {
                    playback?.stop()
                    playback = null
                }
                else -> Unit
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            playback?.stop()
        }
    }
    return if (unavailable) DesktopSound.STOPPED else null
}

@Composable
internal fun DesktopMute(sound: DesktopSound?, toggle: () -> Unit) {
    if (sound != null && !sound.activeRemote) {
        IconButton(if (sound.muted) YIcon.SpeakerOff else YIcon.Speaker,
            if (sound.muted) "Unmute desktop on this device" else "Mute desktop on this device",
            onClick = toggle)
    }
}

@Composable
internal fun DesktopAudioPreference(desktop: JsonElement, send: SendDesktop) {
    val sound = DesktopSound.from(desktop) ?: return
    val stream = desktop["stream"].long ?: return
    val id = desktop["selected"].obj ?: return
    val m = LocalMetrics.current
    T("Audio on next connection", LocalType.current.title)
    for (remote in listOf(false, true)) {
        val checked = remote == sound.remote
        Row(Modifier.fillMaxWidth().heightIn(min = m.touch).semantics { selected = checked }
            .clickable(role = Role.RadioButton) {
                if (!checked) send("desktop.audioRemote", mapOf("id" to id, "stream" to stream, "remote" to remote))
            }, verticalAlignment = Alignment.CenterVertically) {
            T(if (remote) "Leave on remote" else "Play here", modifier = Modifier.weight(1f))
            if (checked) Icon(YIcon.Check, LocalHird.current.text)
        }
    }
}
