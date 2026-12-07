package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.unit.dp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement

/** BTW contents and the local typing buffer disappear with the controller session. */
@Composable
internal fun BtwPane(btw: JsonElement?, send: (String, Any?) -> Unit) {
    val id = btw["id"].text ?: return
    key(id) {
        val type = LocalType.current
        val colors = LocalHird.current
        val entries = btw["entries"].objects
        val busy = btw["busy"].flag()
        val running = btw["state"].text == "running"
        val remote = btw["draft"].text.orEmpty()
        var draft by remember { mutableStateOf(remote) }
        val focus = remember { FocusRequester() }
        val act: (String) -> Unit = { command -> send(command, mapOf("id" to id)) }
        // An accepted send clears the controller buffer. Local keystrokes stay in RAM.
        LaunchedEffect(entries.size) {
            if (remote.isEmpty()) draft = ""
        }
        var focusPending by remember { mutableStateOf(true) }
        LaunchedEffect(id, busy) {
            if (focusPending && btw["editable"].flag()) {
                focus.requestFocus()
                focusPending = false
            }
        }
        Column(Modifier.fillMaxSize().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            T("BTW · Read-only · Not saved", type.ui, colors.accent)
            T("Source: " + (btw["title"].text ?: btw["source"].text.orEmpty()), type.small)
            btw["cutoff"].text?.let { T("Through completed turn $it", type.small, colors.muted) }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                TextAction("Promote to Thread", btw["canPromote"].flag()) { act("btw.promote") }
                TextAction("Close", btw["canClose"].flag()) { act("btw.close") }
            }
            LazyColumn(Modifier.weight(1f).fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                items(entries.size) { index ->
                    val entry = entries[index]
                    T(if (entry["role"].text == "user") "You" else "Agent", type.small, colors.muted)
                    SelectionContainer { T(entry["text"].text.orEmpty(), type.prose) }
                }
            }
            btw["error"].text?.let { T(it, type.small) }
            T("Side question", type.small, colors.muted)
            BasicTextField(draft, {
                draft = it
                send("btw.edit", mapOf("id" to id, "text" to it))
            }, enabled = btw["editable"].flag(), maxLines = 4,
                textStyle = type.prose.copy(color = colors.text), cursorBrush = SolidColor(colors.text),
                modifier = Modifier.fillMaxWidth().focusRequester(focus).background(colors.input).padding(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (running) {
                    TextAction("Stop BTW", !busy) { act("btw.stop") }
                    if (draft.isNotBlank()) PrimaryButton("Stop and send", btw["canStopAndSend"].flag()) { act("btw.stopAndSend") }
                } else PrimaryButton("Send", btw["canSend"].flag()) { act("btw.send") }
            }
        }
    }
}
