package dev.hird.android.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.changedToDownIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned

internal val LocalBrowserInput = compositionLocalOf<BrowserInput?> { null }

/** The switch is one manual handoff. Its own tap must not first claim the browser here. */
internal fun reportPointerInput(point: Offset, thread: String?, region: Rect?, switch: Rect?, report: (String?) -> Unit) {
    if (thread != null && switch?.contains(point) == true) return
    report(thread?.takeIf { region?.contains(point) == true })
}

internal class BrowserInput {
    private var root: LayoutCoordinates? = null
    private var thread: LayoutCoordinates? = null
    private var switch: LayoutCoordinates? = null

    fun threadRegion(threadId: String?, send: (String, Any?) -> Unit) = Modifier
        .onGloballyPositioned { thread = it.takeIf { threadId != null } }
        .onPreviewKeyEvent { event ->
            if (threadId != null && event.type == KeyEventType.KeyDown)
                send("shell.browserInteraction", mapOf("threadId" to threadId))
            false
        }
    fun switchRegion() = Modifier.onGloballyPositioned { switch = it }

    @Composable
    fun observe(threadId: String?, send: (String, Any?) -> Unit): Modifier {
        val currentThread by rememberUpdatedState(threadId)
        val currentSend by rememberUpdatedState(send)
        fun report(id: String?) = currentSend("shell.browserInteraction", mapOf("threadId" to id))

        return Modifier.onGloballyPositioned { root = it }
            .pointerInput(this) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val change = event.changes.firstOrNull { it.changedToDownIgnoreConsumed() }
                            ?: event.changes.firstOrNull().takeIf { event.type == PointerEventType.Scroll }
                            ?: continue
                        val layout = root?.takeIf { it.isAttached } ?: continue
                        reportPointerInput(
                            layout.localToRoot(change.position), currentThread,
                            thread?.takeIf { it.isAttached }?.boundsInRoot(),
                            switch?.takeIf { it.isAttached }?.boundsInRoot(), ::report,
                        )
                    }
                }
            }
    }
}
