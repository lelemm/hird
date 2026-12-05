package dev.yaac.android.ui.transcript

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import dev.yaac.android.core.double
import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.list
import dev.yaac.android.core.str
import dev.yaac.android.core.text
import dev.yaac.android.ui.LocalMetrics
import dev.yaac.android.ui.LocalType
import dev.yaac.android.ui.LocalYaac
import dev.yaac.android.ui.T
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlin.math.roundToInt

internal data class TimelineFrame(
    val index: TimelineIndex,
    val geometry: TimelineGeometry,
    val restingStart: Int,
    val lit: Set<Int>,
) {
    fun windowStart(anchor: TimelineAnchor?): Int =
        if (anchor == null) restingStart
        else index.position(anchor).coerceIn(0, index.entries.size - geometry.capacity)
}

class TimelineState {
    var pickerOpen by mutableStateOf(false)
    internal var active by mutableStateOf<String?>(null)
    internal var manualStart by mutableStateOf<TimelineAnchor?>(null)
    internal var fingerY by mutableFloatStateOf(0f)
    internal var height by mutableFloatStateOf(0f)
    internal var frame: TimelineFrame? = null

    internal fun cancel() {
        active = null
        manualStart = null
    }
}

@Composable
fun rememberTimelineState(threadId: String = ""): TimelineState = remember(threadId) { TimelineState() }

/**
 * Watch the gutter on the initial pass. Ordinary scrolling and selection keep their events
 * until a hold claims the gesture. Enter either end band to page, then return to the marks
 * before entering a band again.
 */
@Composable
fun Modifier.timelineGestures(
    state: TimelineState, prompts: () -> List<JsonObject>, jump: (String) -> Unit, haptic: (Boolean) -> Unit,
): Modifier {
    val gutter = LocalMetrics.current.gutter
    val currentPrompts by rememberUpdatedState(prompts)
    val currentJump by rememberUpdatedState(jump)
    val currentHaptic by rememberUpdatedState(haptic)
    return onSizeChanged { state.height = it.height.toFloat() }.pointerInput(state, gutter) {
        val edge = gutter.toPx()
        val slop = viewConfiguration.touchSlop
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            if (down.position.x !in 0f..<edge || state.frame == null) return@awaitEachGesture
            val stopped = withTimeoutOrNull(TimelineModel.HOLD_MS) {
                do {
                    val event = awaitPointerEvent(PointerEventPass.Final)
                    val finger = event.changes.firstOrNull { it.id == down.id }
                    if (finger == null || !finger.pressed || finger.isConsumed ||
                        event.changes.any { it.id != down.id && it.pressed } ||
                        (finger.position - down.position).getDistance() > slop
                    ) break
                } while (true)
                true
            }
            if (stopped == true) return@awaitEachGesture

            var lastEdge: TimelineEdge? = null
            fun scrub(y: Float): String? {
                val frame = state.frame ?: return null
                val geometry = frame.geometry
                val band = geometry.edgeAt(y)
                val start = frame.windowStart(state.manualStart)
                val next = if (band != null && band != lastEdge) {
                    TimelineModel.page(start, frame.index.entries.size, geometry.capacity, band)
                } else start
                lastEdge = band
                state.manualStart = frame.index.anchorAt(next)
                state.fingerY = y
                return frame.index.entries[next + geometry.slotAt(y)].id
            }

            try {
                state.active = scrub(down.position.y) ?: return@awaitEachGesture
                currentHaptic(true)
                while (true) {
                    val event = awaitPointerEvent(PointerEventPass.Initial)
                    val finger = event.changes.firstOrNull { it.id == down.id }
                    val released = finger?.changedToUp() == true
                    event.changes.forEach { it.consume() }
                    if (finger == null || event.changes.any { it.id != down.id && it.pressed }) break
                    if (released) {
                        val canPick = finger.position.x in 0f..(edge + slop) &&
                            state.frame?.geometry?.containsMark(finger.position.y) == true
                        val chosen = if (state.active != null && canPick) scrub(finger.position.y) else null
                        if (chosen != null && currentPrompts().any { it["id"].text == chosen }) currentJump(chosen)
                        break
                    }
                    if (!finger.pressed) break
                    if (state.active != null && finger.position != finger.previousPosition) {
                        val chosen = scrub(finger.position.y)
                        if (chosen != state.active) {
                            state.active = chosen
                            if (chosen != null) currentHaptic(false)
                        }
                    }
                }
            } finally {
                state.cancel()
            }
        }
    }
}

@Composable
fun TimelineOverlay(
    state: TimelineState,
    prompts: List<JsonObject>,
    timeline: JsonElement? = null,
    listState: LazyListState? = null,
    hasOlderPage: Boolean = false,
    historyAway: Boolean = false,
    onPick: ((String) -> Unit)? = null,
) {
    val c = LocalYaac.current
    val m = LocalMetrics.current
    val density = LocalDensity.current
    val index = remember(prompts) {
        TimelineIndex(prompts.mapNotNull { item ->
            val id = item["id"].text ?: return@mapNotNull null
            TimelineEntry(id, item["rowId"].text ?: id, item["title"].str, item["stamp"].text, item["boundary"].flag())
        })
    }
    val lit by remember(index, listState) {
        derivedStateOf {
            listState?.layoutInfo?.visibleItemsInfo.orEmpty()
                .mapNotNull { index.loadedRows[it.key] }.toSet()
        }
    }
    val atStart = listState != null && !hasOlderPage && !listState.canScrollBackward
    val atEnd = !historyAway && listState?.canScrollForward != true
    val geometry = with(density) {
        val minimum = m.number("timeline", "minEntries", 2f).toInt()
        if (index.entries.size < minimum && index.entries.none { it.boundary }) null
        else TimelineModel.geometry(index.entries.size, state.height, m.dp("timeline", "endInset", 28f).toPx(),
            (timeline["windowPitch"].double?.toFloat() ?: 12f).dp.toPx(),
            m.dp("timeline", "column", 32f).toPx())
    }
    var rememberedStart by remember(state) { mutableStateOf<TimelineAnchor?>(null) }
    val first = lit.filterNot { index.entries[it].boundary }.minOrNull()
    val last = lit.filterNot { index.entries[it].boundary }.maxOrNull()
    val frame = geometry?.let {
        val visible = if (first != null && last != null) first..last else null
        TimelineFrame(index, it, TimelineModel.follow(index.entries.size, it.capacity,
            rememberedStart?.let(index::position), visible, atStart, atEnd), lit)
    }
    SideEffect {
        state.frame = frame
        if (frame != null) rememberedStart = index.anchorAt(frame.restingStart)
    }
    val label = timeline["label"].text ?: "Message timeline"
    val selected = state.active?.let(index::get)
    BackHandler(enabled = state.active != null) { state.cancel() }
    if (state.pickerOpen && onPick != null) {
        val initial = frame?.restingStart ?: 0
        TimelinePicker(label, index.entries, initial, onDismiss = { state.pickerOpen = false }) { id ->
            state.pickerOpen = false
            onPick(id)
        }
    }
    if (frame == null) return

    val start = frame.windowStart(state.manualStart)
    val end = start + frame.geometry.capacity
    if (selected != null) {
        val focus = remember { FocusRequester() }
        Box(Modifier.fillMaxSize().background(c.canvas.copy(alpha = 0.94f))
            .focusRequester(focus)
            .onPreviewKeyEvent { event ->
                if (event.key == Key.Escape && event.type == KeyEventType.KeyDown) {
                    state.cancel()
                    true
                } else false
            }.focusable())
        LaunchedEffect(focus) { focus.requestFocus() }
    }

    val dash = m.dp("timeline", "dash", 7f)
    val litDash = m.dp("timeline", "dashLit", 12f)
    val markLeft = m.dp("timeline", "markLeft", 8f).coerceAtMost((m.gutter - litDash) / 2)
    val stroke = m.dp("timeline", "markStroke", 3f)
    val mutedDash = m.number("timeline", "mutedDash", 0.55f)
    val mutedBoundary = m.number("timeline", "mutedBoundary", 0.45f)
    val boundaryWidth = m.dp("timeline", "boundaryWidth", 5f)
    val boundaryHeight = m.dp("timeline", "boundaryHeight", 3f)
    val hairline = m.dp("line", "hairline", 1f)
    Canvas(Modifier.fillMaxSize()) {
        val x = markLeft.toPx()
        for (i in start until end) {
            val entry = index.entries[i]
            val y = frame.geometry.yOf(i - start)
            val highlighted = i in frame.lit || entry.id == selected?.id
            if (entry.boundary) {
                val w = boundaryWidth.toPx()
                val h = boundaryHeight.toPx()
                val ink = if (highlighted) c.text else c.muted.copy(alpha = mutedBoundary)
                drawRect(ink, Offset(x + hairline.toPx() / 2, y - h / 2), Size(w, h), style = Stroke(hairline.toPx()))
            } else {
                val length = if (highlighted) litDash else dash
                val ink = if (highlighted) c.text else c.muted.copy(alpha = mutedDash)
                drawLine(ink, Offset(x, y), Offset(x + length.toPx(), y), strokeWidth = stroke.toPx())
            }
        }
    }

    if (selected != null) {
        val labels = timeline["pageLabels"]
        fun countText(from: Int, to: Int, direction: String): String? {
            if (from == to) return null
            val promptsBeyond = index.countPrompts(from, to)
            val count = if (promptsBeyond > 0) promptsBeyond else to - from
            val noun = if (promptsBeyond > 0) "Prompts" else "Marks"
            return labels[direction + noun].list.getOrNull(if (count == 1) 0 else 1).text?.let { "$count $it" }
        }
        val counts = listOfNotNull(countText(0, start, "earlier"), countText(end, index.entries.size, "later"))
        TimelinePreview(selected, counts, state.fingerY, label)
    }
}

@Composable
private fun TimelinePreview(entry: TimelineEntry, counts: List<String>, fingerY: Float, label: String) {
    val c = LocalYaac.current
    val type = LocalType.current
    val m = LocalMetrics.current
    Layout(
        modifier = Modifier.fillMaxSize(),
        content = {
            Column(Modifier.clip(RoundedCornerShape(m.cardRadius)).background(c.raised)
                .padding(horizontal = m.cardPadX, vertical = m.cardPadY)) {
                entry.stamp?.let { T(it, type.small, c.muted) }
                T(entry.title.ifBlank { label }, type.ui, maxLines = 4)
                if (counts.isNotEmpty()) T(counts.joinToString(" · "), type.small, c.muted)
            }
        },
    ) { children, constraints ->
        val left = m.touch.roundToPx()
        val right = m.l.roundToPx()
        val width = (constraints.maxWidth - left - right).coerceAtLeast(0)
        val card = children.single().measure(constraints.copy(minWidth = width, maxWidth = width, minHeight = 0))
        layout(constraints.maxWidth, constraints.maxHeight) {
            val y = (fingerY.roundToInt() - card.height / 2).coerceIn(0, constraints.maxHeight - card.height)
            card.place(left, y)
        }
    }
}

@Composable
private fun TimelinePicker(
    label: String, entries: List<TimelineEntry>, initial: Int, onDismiss: () -> Unit, onPick: (String) -> Unit,
) {
    val c = LocalYaac.current
    val type = LocalType.current
    val m = LocalMetrics.current
    Dialog(onDismissRequest = onDismiss) {
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(m.modalRadius)).background(c.raised)) {
            T(label, type.heading, modifier = Modifier.padding(horizontal = m.l, vertical = m.m))
            LazyColumn(Modifier.weight(1f, fill = false), state = rememberLazyListState(initial)) {
                items(entries, key = { it.id }) { entry ->
                    Column(Modifier.fillMaxWidth().heightIn(min = m.touch).clickable { onPick(entry.id) }
                        .padding(horizontal = m.l, vertical = m.s)) {
                        T(entry.title.ifBlank { label }, type.ui)
                        entry.stamp?.let { T(it, type.small, c.muted) }
                    }
                }
            }
        }
    }
}
