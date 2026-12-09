package dev.hird.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import dev.hird.android.core.double
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement
import kotlin.math.ceil
import kotlin.math.roundToInt

private val fields = listOf("cpu" to "C", "ram" to "R", "disk" to "D")

private fun HirdColors.resourceInk(level: String?) = when (level) {
    "critical" -> failure
    "warning" -> warning
    else -> muted
}

private fun platformIcon(system: JsonElement) = when (system["platform"].text) {
    "wsl", "linux" -> "linux"
    "windows" -> "windows"
    "macos" -> "macos"
    else -> "terminal"
}

private fun alert(system: JsonElement): Pair<String,String>? =
    listOf("critical", "warning").firstNotNullOfOrNull { level ->
        fields.firstOrNull { (field, _) -> system[field + "Level"].text == level }?.let { it.first to level }
    }

@Composable
private fun Meter(value: Double?, ink: Color, modifier: Modifier, storage: Boolean = false) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    Canvas(modifier.height(m.xs)) {
        val cells = if (storage) (size.width / m.s.toPx()).toInt().coerceIn(5, 48) else 5
        val gap = m.hair.toPx()
        val width = (size.width - (cells - 1) * gap) / cells
        if (width <= 0) return@Canvas
        val filled = value?.let { ceil(it.coerceIn(0.0, 100.0) * cells / 100.0).toInt() }
        repeat(cells) { i ->
            val origin = Offset(i * (width + gap), 0f)
            val cell = Size(width, size.height)
            if (filled == null) drawRect(c.rule, origin, cell, style = Stroke(width = m.hairline.toPx()))
            else drawRect(when {
                i + 1 == filled -> ink
                i < filled -> c.muted.copy(alpha = 0.65f)
                else -> c.rule
            }, origin, cell)
        }
    }
}

internal fun hasResourceAlert(telemetry: JsonElement?) =
    listOfNotNull(telemetry, telemetry["host"]).any { alert(it) != null }

@Composable
internal fun TargetRailMetrics(telemetry: JsonElement, condensed: Boolean) {
    val c = LocalHird.current
    val systems = listOfNotNull(telemetry, telemetry["host"])
    val m = LocalMetrics.current
    if (condensed) {
        val levels = systems.mapNotNull { alert(it)?.second }
        val level = if ("critical" in levels) "critical" else levels.firstOrNull()
        if (level != null) Box(Modifier.size(m.xs).background(c.resourceInk(level)).semantics { contentDescription = "Target resources: $level" })
        return
    }
    Column(Modifier.padding(bottom = m.s), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(m.xs)) {
        for (s in systems) {
            Column(horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier.semantics { contentDescription = s["name"].text.orEmpty() },
                verticalArrangement = Arrangement.spacedBy(m.xs)) {
                DesignIcon(platformIcon(s), c.muted, size = m.icon)
                for ((field, _) in fields) Row(
                    Modifier.width(m.xxl + m.xs).height(m.l),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    DesignIcon(if (field == "ram") "memory" else field, c.muted, size = m.m)
                    val percent = s[field + "Percent"].double?.let { "${it.coerceIn(0.0,100.0).roundToInt()}%" } ?: "—"
                    T(percent, LocalType.current.small.copy(fontSize = LocalType.current.small.fontSize * 0.75f),
                        c.resourceInk(s[field + "Level"].text), maxLines = 1)
                }
            }
        }
    }
}

@Composable
internal fun TargetResourceFooter(telemetry: JsonElement, modifier: Modifier = Modifier, short: Boolean = false) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val type = LocalType.current
    val systems = listOfNotNull(telemetry, telemetry["host"])
    var selected by remember(telemetry["name"].text, systems.size) { mutableIntStateOf(0) }
    var expanded by remember(short) { mutableStateOf(!short) }
    val s = systems[selected]
    Column(modifier.fillMaxWidth().verticalScroll(rememberScrollState())
        .padding(horizontal = m.panelInset, vertical = m.xs), verticalArrangement = Arrangement.spacedBy(m.xs)) {
        if (short) {
            val level = systems.mapNotNull { alert(it)?.second }.let { if ("critical" in it) "critical" else it.firstOrNull() }
            Row(Modifier.fillMaxWidth().heightIn(min = m.touch).clickable { expanded = !expanded }.semantics { stateDescription = if (expanded) "Expanded" else "Collapsed" },
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(m.s)) {
                T(if (expanded) "Hide target resources" else "Show target resources", type.ui, c.muted)
                if (level != null) Box(Modifier.size(m.xs).background(c.resourceInk(level)))
            }
            if (!expanded) return@Column
        }
        Row(horizontalArrangement = Arrangement.spacedBy(m.m)) {
            for ((i, system) in systems.withIndex()) {
                val selectable = systems.size > 1
                val tab = if (selectable) Modifier.weight(1f).heightIn(min = m.touch)
                    .clickable(onClickLabel = "Show target resources") { selected = i } else Modifier
                Row(tab, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(m.xs)) {
                    DesignIcon(platformIcon(system), if (i == selected) c.text else c.muted, size = m.icon)
                    Column {
                        T(system["name"].text ?: "Target", type.small, if (i == selected) c.text else c.muted,
                            weight = if (i == selected) FontWeight.Bold else FontWeight.Normal, maxLines = 1)
                        if (i != selected) alert(system)?.let { (field,level) ->
                            val value = system[field + "Percent"].double
                            val label = if (field == "disk") { if (system["diskKind"].text == "busyEstimate") "Disk (est.)" else "Disk pressure" } else field.uppercase()
                            if (value != null) T("$label ${value.toInt()}%", type.small, c.resourceInk(level), maxLines = 1)
                        }
                    }
                }
            }
        }
        if (!s["available"].flag()) {
            T("Telemetry unavailable", type.small, c.muted)
            return@Column
        }
        Row(Modifier.fillMaxWidth()) {
            for ((field, label) in listOf("cpu" to if (s["cpuKind"].text == "queueEstimate") "CPU (est.)" else "CPU pressure", "ram" to "Memory", "disk" to if (s["diskKind"].text == "busyEstimate") "Disk busy (est.)" else "Disk pressure")) {
                Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(m.xs)) {
                    val ink = c.resourceInk(s[field + "Level"].text)
                    T(label, type.small, c.muted)
                    T(s[field].text ?: "—", type.title, ink)
                    Meter(s[field + "Percent"].double, ink, Modifier.width(m.xxl))
                    if (field == "ram") T(s["ramDetail"].text.orEmpty(), type.small, c.muted)
                }
            }
        }
        val volumes = s["volumes"].objects
        var allVolumes by remember(s["name"].text) { mutableStateOf(false) }
        val primary = volumes.takeWhile { it["project"].flag() || it["worktree"].flag() }.size.coerceAtLeast(1)
        for (v in if (allVolumes) volumes else volumes.take(primary)) {
            val used = v["used"].double
            val ink = when { v["critical"].flag() -> c.failure; used != null && used >= 90 -> c.warning; else -> c.muted }
            Row {
                val label = v["label"].text.orEmpty()
                T(label, type.small, c.text, Modifier.weight(1f), maxLines = 1)
                T(used?.let { "${it.toInt()}% used" } ?: "—", type.small, ink)
            }
            Meter(used, ink, Modifier.fillMaxWidth(), storage = true)
            Row(Modifier.fillMaxWidth()) {
                T("${v["free"].text ?: "—"} free", type.small, c.muted, Modifier.weight(1f))
                when {
                    v["project"].flag() -> T("Project location", type.small, c.muted)
                    v["worktree"].flag() -> T("Worktree location", type.small, c.muted)
                }
            }
        }
        if (volumes.size > primary) {
            val n = volumes.size - primary
            val label = if (allVolumes) "Show fewer volumes" else "Show $n more volume" + if (n == 1) "" else "s"
            TextAction(label, color = c.muted, style = type.ui, modifier = Modifier
                .heightIn(min = m.touch).semantics { stateDescription = if (allVolumes) "Expanded" else "Collapsed" }) {
                allVolumes = !allVolumes
            }
        }
    }
}
