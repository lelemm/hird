package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/**
 * Schedules (P627, docs/14-android.md): the **Threads | Schedules** tabs at the top of the
 * thread list, the schedule list, and the schedule part of the draft screen. The controller
 * (`view_controller/schedules.rs`) says what is shown; this only draws it.
 */

/** The two tabs, as text: the chosen one in the normal colour, the other muted. */
@Composable
fun ScheduleTabs(sidebar: JsonElement?, enabled: Boolean, send: (String, Any?) -> Unit, trailing: (@Composable () -> Unit)? = null) {
    val tabs = sidebar["scheduleTabs"].objects
    if (tabs.isEmpty() && trailing == null) return
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Row(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset - metrics.s), verticalAlignment = Alignment.CenterVertically) {
        for ((i, tab) in tabs.withIndex()) {
            if (i > 0) T("|", type.ui, c.muted)
            val on = tab["selected"].flag()
            Box(Modifier.heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
                .semantics { selected = on }
                .clickable(enabled = enabled && !on, role = Role.Tab) { send("sidebar.action", mapOf("action" to tab["id"].str)) }
                .padding(horizontal = metrics.s), contentAlignment = Alignment.Center) {
                T(tab["label"].str, type.ui, if (on) c.text else c.muted, weight = if (on) FontWeight.SemiBold else null)
            }
        }
        if (trailing != null) {
            Spacer(Modifier.weight(1f))
            trailing()
        }
    }
}

/** The schedule list, grouped like the thread list. A tap opens the schedule's draft. */
@Composable
fun ScheduleList(sidebar: JsonElement?, enabled: Boolean, send: (String, Any?) -> Unit, openThread: (String) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val schedules = sidebar["schedules"]
    val sections = schedules["sections"].objects
    LazyColumn(modifier.fillMaxWidth()) {
        if (sections.isEmpty()) item("schedules-empty") {
            T(schedules["empty"].str, type.ui, c.muted, modifier = Modifier.padding(metrics.panelInset, metrics.m))
        }
        for (section in sections) {
            item("schedules:" + section["id"].str) {
                T(section["label"].str, type.small, c.muted, maxLines = 1,
                    modifier = Modifier.padding(start = metrics.panelInset, end = metrics.panelInset, top = metrics.m, bottom = metrics.xs))
            }
            items(section["rows"].objects, key = { it["id"].str }) { row ->
                ScheduleRow(row, enabled) {
                    send("sidebar.action", mapOf("action" to row["id"].str))
                    openThread("")
                }
            }
        }
    }
}

@Composable
private fun ScheduleRow(row: JsonObject, enabled: Boolean, onOpen: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val open = row["selected"].flag()
    val tone = row["tone"].text
    var m = Modifier.fillMaxWidth().padding(horizontal = metrics.xs).clip(RoundedCornerShape(metrics.controlRadius))
    if (open) m = m.background(c.selected)
    Row(m.clickable(enabled = enabled, onClick = onOpen)
        .semantics { selected = open }
        .heightIn(min = metrics.twoLine.coerceAtLeast(metrics.touch)).padding(end = metrics.s, top = metrics.xs, bottom = metrics.xs),
        verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.width(metrics.panelInset + metrics.s), contentAlignment = Alignment.Center) {
            if (tone.isNullOrEmpty()) DesignIcon("clock", c.muted) else ListStateMark(tone)
        }
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                T(row["title"].str, type.ui, if (row["status"].str == "paused") c.muted else c.text, maxLines = 1, modifier = Modifier.weight(1f))
                row["right"].text?.takeIf { it.isNotBlank() }?.let { T(it, type.small, c.muted, maxLines = 1) }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                row["logo"].text?.let { d ->
                    val tint = row["logoColor"].text?.let { runCatching { androidx.compose.ui.graphics.Color(android.graphics.Color.parseColor(it)) }.getOrNull() } ?: c.muted
                    Logo(d, tint, size = metrics.icon)
                }
                row["branch"].text?.takeIf { it.isNotBlank() }?.let { T(it, type.small, c.muted, maxLines = 1) }
                T(row["when"].str, type.small, c.muted, maxLines = 1)
            }
            row["note"].text?.let { T(it, type.small, c.muted, maxLines = 1) }
        }
    }
}

/**
 * A schedule draft's *when* ("Every ‹weekday› at ‹08:00›,") above the new-thread sentence, the
 * hour through the system time picker; and under it the run mode, the title, what saving said,
 * **Run now** · **Pause** · **Delete** and **Runs**.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ScheduleWhen(composer: JsonObject, send: (String, Any?) -> Unit) {
    val schedule = composer["schedule"] as? JsonObject ?: return
    val c = LocalHird.current
    val type = LocalType.current
    val key = composer["key"].str
    val metrics = LocalMetrics.current
    val words = type.prose
    val context = LocalContext.current
    // Which sheet is open; its items come from each new frame, so ticks and choices show at once.
    var daysOpen by remember { mutableStateOf(false) }
    var kindsOpen by remember { mutableStateOf(false) }
    val forge = schedule["forge"].text
    // A forge event has no days: a day sheet left open does not come back with days and an hour.
    LaunchedEffect(forge) { if (forge != null) daysOpen = false }
    FlowRow(Modifier.padding(horizontal = metrics.panelInset), horizontalArrangement = Arrangement.spacedBy(metrics.s, Alignment.CenterHorizontally),
        verticalArrangement = Arrangement.spacedBy(metrics.xs), itemVerticalAlignment = Alignment.CenterVertically) {
        // Days and an hour, or a forge event where the target reads them (P627).
        val kind = ActionItem.of(schedule["kind"])
        if (kind != null) Selector(kind.label, words) { kindsOpen = true } else T(schedule["lead"].str, words, c.muted)
        if (forge == null) {
            ActionItem.of(schedule["days"])?.let { d -> Selector(d.label, words) { daysOpen = true } }
            T(schedule["at"].str, words, c.muted)
            Selector(schedule["clock"].str, words) {
                // The system time picker (P627).
                android.app.TimePickerDialog(context, { _, hour, minute ->
                    send("composer.scheduleTime", mapOf("key" to key, "hour" to hour, "minute" to minute))
                }, schedule["hour"].int ?: 8, schedule["minute"].int ?: 0, android.text.format.DateFormat.is24HourFormat(context)).show()
            }
            schedule["zone"].text?.takeIf { it.isNotBlank() }?.let { T(it, type.small, c.muted) }
        } else if (schedule["branch"] != null && schedule["branch"] !is kotlinx.serialization.json.JsonNull) {
            var branch by remember(key) { mutableStateOf(schedule["branch"].str) }
            LaunchedEffect(branch) { if (branch != schedule["branch"].str) send("composer.scheduleBranch", mapOf("key" to key, "text" to branch)) }
            Box(Modifier.clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).heightIn(min = metrics.touch)
                .padding(horizontal = metrics.s), contentAlignment = Alignment.CenterStart) {
                if (branch.isEmpty()) T(schedule["branchPlaceholder"].str, words, c.muted, maxLines = 1)
                BasicTextField(branch, { branch = it.take(200) }, singleLine = true, textStyle = words.copy(color = c.text),
                    cursorBrush = SolidColor(c.text), modifier = Modifier.width(metrics.xxl * 4))
            }
        }
        T(",", words, c.muted)
    }
    ActionItem.of(schedule["kind"])?.takeIf { kindsOpen }?.let { k -> ActionSheet(k.label, k.children, { kindsOpen = false }) { a ->
        send("composer.action", mapOf("key" to key, "id" to a.id))
    } }
    ActionItem.of(schedule["days"])?.takeIf { daysOpen }?.let { d -> ActionSheet(d.label, d.children, { daysOpen = false }, keepOpenOnCheck = true) { a ->
        send("composer.action", mapOf("key" to key, "id" to a.id))
    } }
}

@Composable
private fun Selector(label: String, style: androidx.compose.ui.text.TextStyle, onClick: () -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Row(Modifier.clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).clickable(onClick = onClick)
        .heightIn(min = metrics.touch).padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically) {
        T(label, style, maxLines = 1)
    }
}

/** Under the sentence: the run mode, the title, the status, the actions and the runs. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ScheduleDetails(composer: JsonObject, send: (String, Any?) -> Unit) {
    val schedule = composer["schedule"] as? JsonObject ?: return
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val key = composer["key"].str
    val act: (ActionItem) -> Unit = { a -> if (a.enabled) send("composer.action", mapOf("key" to key, "id" to a.id)) }
    Column(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(metrics.s)) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.m, Alignment.CenterHorizontally)) {
            for (mode in ActionItem.list(schedule["runModes"])) {
                Row(Modifier.clip(RoundedCornerShape(metrics.controlRadius)).clickable { act(mode) }.semantics { selected = mode.checked == true }
                    .heightIn(min = metrics.touch).padding(horizontal = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
                    T(if (mode.checked == true) "●" else "○", type.ui, if (mode.checked == true) c.text else c.muted)
                    T(" " + mode.label, type.ui)
                }
            }
        }
        var title by remember(key) { mutableStateOf(schedule["title"].str) }
        LaunchedEffect(title) { if (title != schedule["title"].str) send("composer.scheduleTitle", mapOf("key" to key, "text" to title)) }
        Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(metrics.s)) {
            if (title.isEmpty()) T(schedule["titlePlaceholder"].str, type.ui, c.muted, maxLines = 1)
            BasicTextField(title, { title = it.take(120) }, singleLine = true, textStyle = type.ui.copy(color = c.text),
                cursorBrush = SolidColor(c.text), modifier = Modifier.fillMaxWidth())
        }
        schedule["status"].text?.let { T(it, type.small, if (schedule["statusTone"].str == "failed") c.failure else c.muted) }
        val actions = ActionItem.list(schedule["actions"])
        if (actions.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.s, Alignment.CenterHorizontally)) {
            for (a in actions) TextAction(a.label, a.enabled, color = if (a.danger) c.failure else c.text) { act(a) }
        }
        schedule["runsLabel"].text?.let { T(it, type.small, c.muted) }
        for (line in (schedule["skipped"] as? kotlinx.serialization.json.JsonArray).orEmpty()) line.text?.let { T(it, type.small, c.muted) }
        for (run in ActionItem.list(schedule["runs"])) {
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.controlRadius)).clickable { act(run) }
                .heightIn(min = metrics.touch).padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically) {
                T(run.label, type.ui, maxLines = 1, modifier = Modifier.weight(1f))
                run.detail?.let { T(it, type.small, c.muted) }
            }
        }
    }
}
