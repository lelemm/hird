package dev.hird.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.text
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonElement

/** Intent is keyed by the destination, not by whichever old frame is still arriving. */
internal data class ConversationOpening(val id: String, val title: String, val command: String, val attempt: Int) {
    fun arrived(selected: String?, transcript: String?) = id == selected && id == transcript
}

internal enum class ConversationHistory { Opening, Syncing, Offline, Failed, Ready }

internal fun conversationHistory(view: JsonElement?, hasRows: Boolean): ConversationHistory = when (view["history"]["state"].text) {
    "opening" -> ConversationHistory.Opening
    "syncing" -> ConversationHistory.Syncing
    "offline" -> ConversationHistory.Offline
    "failed" -> ConversationHistory.Failed
    "ready" -> ConversationHistory.Ready
    // Older bridge frames, and the empty interval before the first selection frame.
    else -> if (view["loading"].flag() || view == null) {
        if (hasRows) ConversationHistory.Syncing else ConversationHistory.Opening
    } else ConversationHistory.Ready
}

@Composable
internal fun ConversationPlaceholder(shell: JsonElement?, opening: ConversationOpening, timedOut: Boolean, onBack: (() -> Unit)?, listDrawer: Boolean = false, retry: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Column(Modifier.fillMaxSize().statusBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            // The short layout (P626) opens its thread-list drawer here, as its thread header does.
            if (onBack != null && listDrawer) IconButton(YIcon.Menu, "Threads", size = metrics.actionIcon, onClick = onBack)
            else if (onBack != null) IconButton(YIcon.Back, "Back to the list", size = metrics.actionIcon, onClick = onBack)
            T(opening.title, type.title, maxLines = 2, modifier = Modifier.padding(metrics.xs))
        }
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            val offline = shell["hub"]["unreachable"].flag()
            val history = if (offline) ConversationHistory.Offline else if (timedOut) ConversationHistory.Failed else ConversationHistory.Opening
            ConversationStatus(history, if (offline) "The hub is disconnected." else if (timedOut) "The conversation did not open." else null,
                "No messages yet", retry, Modifier, opening)
        }
    }
}

@Composable
internal fun ConversationStatus(status: ConversationHistory, detail: String?, empty: String, retry: () -> Unit, modifier: Modifier, identity: Any?) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val opening = status == ConversationHistory.Opening || status == ConversationHistory.Syncing
    val failed = status == ConversationHistory.Failed || status == ConversationHistory.Offline
    var spinner by remember(identity, opening) { mutableStateOf(false) }
    LaunchedEffect(identity, opening) {
        if (opening) { delay(200); spinner = true }
    }
    Column(modifier.padding(horizontal = metrics.gutter).semantics { liveRegion = LiveRegionMode.Polite },
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(metrics.xs)) {
        Row(horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
            if (spinner && opening) CircularProgressIndicator(Modifier.size(16.dp), color = c.accent, strokeWidth = 2.dp)
            T(when {
                opening -> "Loading conversation…"
                failed -> "Could not load conversation"
                else -> empty
            }, type.ui, if (failed) c.failure else c.text, align = TextAlign.Center)
        }
        val explanation = if (opening) "Fetching the latest messages." else if (failed) detail else null
        if (!explanation.isNullOrBlank()) T(explanation, type.small, c.muted, align = TextAlign.Center)
        if (failed) TextAction("Try again", onClick = retry)
    }
}
