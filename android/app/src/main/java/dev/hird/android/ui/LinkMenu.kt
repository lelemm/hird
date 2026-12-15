package dev.hird.android.ui

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.text.BasicText
import androidx.compose.material3.DropdownMenu
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.Dp
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.str
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonElement

/**
 * "Open in …" for a link in the transcript (P747): the controller's rows (`browser.linkOpen`,
 * `{id, label}`), the same for every `http(s)` link. [open] sends `transcript.openLink`; the
 * device's default browser (`link.open.default`) is opened here.
 */
class LinkOpenMenu(val rows: List<Pair<String, String>>, val open: (url: String, id: String) -> Unit) {
    companion object {
        fun from(browser: JsonElement?, threadId: String, send: (String, Any?) -> Unit) = LinkOpenMenu(
            browser?.let { b -> b["linkOpen"].objects.map { it["id"].str to it["label"].str } }.orEmpty(),
        ) { url, id -> send("transcript.openLink", mapOf("threadId" to threadId, "url" to url, "id" to id)) }
    }
}

internal val LocalLinkOpen = staticCompositionLocalOf<LinkOpenMenu?> { null }

private fun httpLink(url: String) = url.startsWith("http://", true) || url.startsWith("https://", true)

private fun linkAt(text: AnnotatedString, layout: TextLayoutResult, at: Offset): String? {
    val offset = layout.getOffsetForPosition(at)
    if (offset >= text.length) return null
    val line = layout.getLineForOffset(offset)
    if (at.x < layout.getLineLeft(line) || at.x > layout.getLineRight(line)) return null
    return text.getLinkAnnotations(offset, offset + 1).firstNotNullOfOrNull { (it.item as? LinkAnnotation.Url)?.url }
}

/** Text whose links show **Copy link** and "Open in …" on a long press. */
@Composable
internal fun LinkText(text: AnnotatedString, modifier: Modifier = Modifier, style: TextStyle) {
    val menu = LocalLinkOpen.current
    if (menu == null || text.getLinkAnnotations(0, text.length).isEmpty()) {
        BasicText(text, modifier, style = style)
        return
    }
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    var held by remember { mutableStateOf<Pair<String, Offset>?>(null) }
    val clipboard = LocalClipboardManager.current
    val uri = LocalUriHandler.current
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Box(modifier) {
        BasicText(text, Modifier.pointerInput(text) {
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                val url = layout?.let { linkAt(text, it, down.position) } ?: return@awaitEachGesture
                // Only a finger held still until the timeout is a long press: lifting it is a tap,
                // and moving past the touch slop (or a scroll taking the change) is a scroll.
                val slop = viewConfiguration.touchSlop
                val ended = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val change = event.changes.firstOrNull { it.id == down.id } ?: return@withTimeoutOrNull true
                        if (!change.pressed || change.isConsumed) return@withTimeoutOrNull true
                        if ((change.position - down.position).getDistance() > slop) return@withTimeoutOrNull true
                    }
                    @Suppress("UNREACHABLE_CODE") true
                }
                if (ended != null) return@awaitEachGesture
                held = url to down.position
                // The press is the menu's: not a selection, not a tap on the link.
                do {
                    val event = awaitPointerEvent(PointerEventPass.Initial)
                    event.changes.forEach { it.consume() }
                } while (event.changes.any { it.pressed })
            }
        }, style = style, onTextLayout = { layout = it })
        val shown = held
        if (shown != null) {
            val (url, at) = shown
            Box(Modifier.offset { IntOffset(at.x.toInt(), at.y.toInt()) }) {
                DropdownMenu(true, { held = null }, containerColor = c.raised, tonalElevation = Dp(0f), shape = RoundedCornerShape(metrics.controlRadius)) {
                    val rows = listOf("link.copy" to "Copy link") + if (httpLink(url)) menu.rows else emptyList()
                    for ((id, label) in rows) {
                        Box(Modifier.fillMaxWidth().heightIn(min = metrics.touch).testTag(id).clickable {
                            held = null
                            when (id) {
                                "link.copy" -> clipboard.setText(AnnotatedString(url))
                                "link.open.default" -> runCatching { uri.openUri(url) }
                                else -> menu.open(url, id)
                            }
                        }.padding(horizontal = metrics.l), contentAlignment = Alignment.CenterStart) {
                            T(label, LocalType.current.ui)
                        }
                    }
                }
            }
        }
    }
}
