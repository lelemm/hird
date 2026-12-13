package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.text
import dev.hird.android.ui.transcript.PublicRow
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

private fun wakeAction(threadId: String, row: PublicRow, action: ActionItem) =
    mapOf("threadId" to threadId, "id" to row.id, "action" to action.id, "fallback" to true)

@Composable
internal fun PinnedWake(
    descriptor: JsonElement,
    threadId: String,
    send: (Map<String, Any?>) -> Unit,
) {
    val model = remember(descriptor) { PublicRow.read(descriptor) }
    val type = LocalType.current
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val x = metrics.m
    val y = metrics.dp("row", "padY", 6f)
    val shape = RoundedCornerShape(metrics.cardRadius)
    val action = model.actions.singleOrNull()
    val requester = remember(threadId, model.id) { FocusRequester() }
    var focused by remember(requester) { mutableStateOf(false) }
    val focusToken = descriptor["focusToken"].text
    Row(
        Modifier.fillMaxWidth().padding(horizontal = metrics.gutter).padding(bottom = metrics.xs)
            .heightIn(min = metrics.touch).clip(shape).background(c.panel)
            .then(if (focused) Modifier.border(metrics.dp("line", "focus", 2f), c.focus, shape) else Modifier)
            .focusRequester(requester).onFocusChanged { focused = it.isFocused }.focusable()
            .padding(start = x, end = metrics.hair),
        horizontalArrangement = Arrangement.spacedBy(metrics.s),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        DesignIcon("clock", c.muted)
        if (action == null || model.incompatible) {
            PublicRowContent(model) { send(wakeAction(threadId, model, it)) }
        } else {
            Column(Modifier.weight(1f).padding(vertical = y)) {
                T(model.summary, type.rowTitle)
                model.state?.let { T(it, type.small, c.muted) }
                if (!action.enabled) action.detail?.let { T(it, type.small, c.muted) }
            }
            Box(
                Modifier.sizeIn(minWidth = metrics.touch, minHeight = metrics.touch)
                    .clip(RoundedCornerShape(metrics.controlRadius))
                    .clickable(
                        enabled = action.enabled, role = Role.Button,
                        onClickLabel = descriptor["actions"].objects.singleOrNull()?.get("help").text,
                    ) { send(wakeAction(threadId, model, action)) }
                    .padding(horizontal = metrics.s),
                contentAlignment = Alignment.Center,
            ) {
                T(action.label, type.small, if (action.enabled) c.text else c.unavailable)
            }
        }
    }
    LaunchedEffect(requester, focusToken) {
        if (focusToken != null) requester.requestFocus()
    }
}

@Composable
internal fun WakeHistoryRow(
    row: JsonElement,
    delivery: Boolean,
    threadId: String,
    send: (Map<String, Any?>) -> Unit,
) {
    val model = remember(row) { PublicRow.read(row) }
    if (model.incompatible || model.state?.isNotEmpty() == true || model.actions.size > 1 ||
        model.actions.any { !delivery || !it.enabled }
    ) {
        PublicRowContent(model) { send(wakeAction(threadId, model, it)) }
        return
    }
    val type = LocalType.current
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val action = model.actions.singleOrNull()
    val ink = if (action == null) c.muted else c.text
    val hit = if (action == null) Modifier else Modifier.clickable(onClickLabel = action.label) {
        send(wakeAction(threadId, model, action))
    }
    val height = if (delivery) metrics.touch else metrics.oneLine
    val rule = metrics.dp("line", "hairline", 1f)
    // What started a forge run (P627): the event's data, one muted line each, under the divider.
    val details = ((row as? JsonObject)?.get("details") as? JsonArray)
        ?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.orEmpty()
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = height).then(hit).padding(vertical = metrics.xs),
        horizontalArrangement = Arrangement.spacedBy(metrics.s),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (delivery) Box(Modifier.weight(1f).height(rule).background(c.rule))
        Row(
            horizontalArrangement = Arrangement.spacedBy(metrics.s),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DesignIcon("clock", ink)
            T(model.summary, type.small, ink, Modifier.weight(1f, fill = false),
                weight = FontWeight.Bold.takeIf { delivery }, align = TextAlign.Center.takeIf { delivery })
        }
        if (delivery) Box(Modifier.weight(1f).height(rule).background(c.rule))
    }
    details.forEach { T(it, type.small, c.muted, maxLines = 1, align = TextAlign.Center) }
    }
}
