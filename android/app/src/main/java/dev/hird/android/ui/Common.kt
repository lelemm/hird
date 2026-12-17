package dev.hird.android.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

@Composable
fun T(
    text: String,
    style: TextStyle = LocalType.current.ui,
    color: Color = LocalHird.current.text,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    weight: FontWeight? = null,
    align: TextAlign? = null,
) {
    BasicText(
        text, modifier,
        style = style.copy(color = color, fontWeight = weight ?: style.fontWeight, textAlign = align ?: TextAlign.Unspecified),
        maxLines = maxLines, overflow = TextOverflow.Ellipsis,
    )
}

/** The mark for a state word, as `SidebarItems.Mark` and `MainWindow.Header.MarkGlyph` draw it. */
@Composable
fun StateMark(tone: String?, glyph: String? = null, size: Dp = 16.dp, fast: Boolean = false, ultrafast: Boolean = false) {
    val c = LocalHird.current
    when (tone) {
        "running" -> RunningSpinner(if (ultrafast) c["HirdUltrafast"] else if (fast) c["HirdFast"] else c.text, size = size, fast = fast, ultrafast = ultrafast)
        "waiting" -> Icon(YIcon.Hourglass, c.muted, size = size, strokeWidth = 1.8f)
        // Its turn ended while processes it started still run (P439).
        "background" -> Icon(YIcon.Prompt, c.muted, size = size, strokeWidth = 2f)
        "needs", "needsYou", "needs you" -> T("!", LocalType.current.title.copy(fontSize = 18.sp), c.failure, weight = FontWeight.Bold)
        "paused" -> Icon(YIcon.Pause, c.muted, size = size * 0.8f)
        "failed" -> Icon(YIcon.Close, c.failure, size = size)
        "done" -> Icon(YIcon.Check, c.success, size = size)
        "offline", "off" -> Icon(YIcon.Unlink, c.muted, size = size, strokeWidth = 1.8f)
        else -> if (!glyph.isNullOrEmpty()) T(glyph, color = c.muted) else Spacer(Modifier.size(size))
    }
}

/** "(!) 2": opens the next thread that needs you (`shell.needs`). Hidden when nothing does. */
@Composable
fun NeedsButton(count: Int, onClick: () -> Unit) {
    if (count <= 0) return
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Row(
        Modifier.clip(RoundedCornerShape(metrics.controlRadius)).clickable(onClickLabel = "Next thread that needs you", onClick = onClick)
            .heightIn(min = metrics.touch).widthIn(min = metrics.touch).padding(horizontal = metrics.s),
        horizontalArrangement = Arrangement.Center,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        T("!", LocalType.current.title, c.failure, weight = FontWeight.Bold)
        Spacer(Modifier.width(4.dp))
        T(count.toString(), LocalType.current.title.copy(fontWeight = FontWeight.Normal), c.failure)
    }
}

@Composable
fun IconButton(icon: YIcon, description: String, tint: Color = LocalHird.current.text, size: Dp = 22.dp, enabled: Boolean = true, strokeWidth: Float = 2f, onClick: () -> Unit) {
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    Box(
        Modifier.size(if (composer) metrics.composerIconHit else metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable(enabled = enabled, onClickLabel = description, onClick = onClick)
            // Read by TalkBack (K04), and how tests find the icon.
            .semantics { contentDescription = description }
            .alpha(if (enabled) 1f else 0.4f),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, tint, size = size, strokeWidth = strokeWidth) }
}

/** The one filled button on a screen. */
@Composable
fun PrimaryButton(label: String, enabled: Boolean = true, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    val indication = remember(c.accentPressed) { PressedFill(c.accentPressed) }
    // Dimmed by colour, not by a layer: a graphics layer around the button failed to draw on the
    // software-rendered emulator.
    val a = if (enabled) 1f else 0.45f
    Box(
        modifier.heightIn(min = if (composer) metrics.composerButtonHeight else metrics.touch)
            .clip(RoundedCornerShape(metrics.controlRadius)).background(c.accent.copy(alpha = a))
            .clickable(interactionSource = null, indication = indication, enabled = enabled, onClick = onClick).padding(horizontal = if (composer) metrics.composerButtonPadX else metrics.l, vertical = if (composer) metrics.composerButtonPadY else metrics.xs),
        contentAlignment = Alignment.Center,
    ) {
        val style = LocalType.current.ui
        val ink = if (enabled) c.onAccent else c.onAccent.copy(alpha = 0.7f)
        T(label, if (composer) LocalType.current.composerAction else style, ink, weight = FontWeight.Bold,
            maxLines = if (composer) 1 else Int.MAX_VALUE)
    }
}

/** A plain text button: no outline, no fill. */
@Composable
fun TextAction(label: String, enabled: Boolean = true, color: Color = LocalHird.current.text, modifier: Modifier = Modifier, style: TextStyle = if (LocalComposerChrome.current) LocalType.current.composerAction else LocalType.current.ui, onClick: () -> Unit) {
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    Box(
        modifier.heightIn(min = if (composer) metrics.composerButtonHeight else metrics.touch)
            .clip(RoundedCornerShape(metrics.controlRadius)).clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = metrics.m, vertical = if (composer) metrics.composerButtonPadY else metrics.xs),
        contentAlignment = Alignment.Center,
    ) {
        val ink = if (enabled) color else if (composer) color.copy(alpha = 0.45f) else LocalHird.current.unavailable
        T(label, style, ink, maxLines = if (composer) 1 else Int.MAX_VALUE)
    }
}

@OptIn(ExperimentalFoundationApi::class)
fun Modifier.tapAndHold(onTap: () -> Unit, onHold: (() -> Unit)?): Modifier =
    combinedClickable(onClick = onTap, onLongClick = onHold)

/** An action descriptor: `{id, label, enabled, detail?, danger?, checked?, children?}`; empty id = separator. */
data class ActionItem(val id: String, val label: String, val enabled: Boolean, val detail: String?, val danger: Boolean, val checked: Boolean?, val children: List<ActionItem>, val primary: Boolean) {
    val separator get() = id.isEmpty() && label.isEmpty()
    companion object {
        fun of(e: JsonElement?): ActionItem? {
            val o = e as? JsonObject ?: return null
            val checked = o["checked"]
            return ActionItem(
                o["id"].str, o["label"].str, o["enabled"].flag(), o["detail"].text, o["danger"].flag(),
                if (checked is kotlinx.serialization.json.JsonPrimitive && !checked.isString && checked !is kotlinx.serialization.json.JsonNull) checked.flag() else null,
                o["children"].objects.mapNotNull { of(it) }, o["primary"].flag(),
            )
        }
        fun list(e: JsonElement?): List<ActionItem> = e.objects.mapNotNull { of(it) }
    }
}

/** Ordinary menus keep group context and dispatch the original actionable descriptors. */
internal data class GroupedAction(val item: ActionItem, val depth: Int, val key: String)

internal fun groupedActions(items: List<ActionItem>, flatten: Boolean = true): List<GroupedAction> {
    fun addGroup(items: List<ActionItem>, group: String, depth: Int): List<GroupedAction> = buildList {
        val counts = mutableMapOf<String, Int>()
        for (item in items) {
            val name = item.id.ifEmpty { item.label }
            val occurrence = counts.getOrDefault(name, 0)
            counts[name] = occurrence + 1
            val key = "$group/${name.length}:$name:$occurrence"
            add(GroupedAction(item, depth, key))
            if (flatten) addAll(addGroup(item.children, key, depth + 1))
        }
    }
    return addGroup(items, "", 0)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun HirdSheet(onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = c.raised, contentColor = c.text, tonalElevation = metrics.zero, scrimColor = c.scrim,
        shape = RoundedCornerShape(topStart = metrics.sheetRadius, topEnd = metrics.sheetRadius),
        sheetMaxWidth = metrics.dp("commander", "width", 600f),
        content = content,
    )
}

/** A flat menu with the controller's labels, group context, reasons, checks and order. */
@Composable
fun ActionSheet(title: String?, items: List<ActionItem>, onDismiss: () -> Unit, keepOpenOnCheck: Boolean = false, onPick: (ActionItem) -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    var path by remember { mutableStateOf<List<String>>(emptyList()) }
    val levels = remember(items, path) {
        buildList {
            var children = items
            for (id in path) {
                val item = children.firstOrNull { it.id == id && it.children.isNotEmpty() } ?: break
                add(item)
                children = item.children
            }
        }
    }
    val heading = levels.lastOrNull()?.label ?: title
    val shown = levels.lastOrNull()?.children ?: items
    val rows = remember(shown, composer) { groupedActions(shown, flatten = !composer) }
    // A shared leading slot keeps checked choices aligned without indenting ordinary menus.
    val checked = rows.any { it.item.checked != null }
    HirdSheet(onDismiss) {
        LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = metrics.m)) {
            if (!heading.isNullOrEmpty()) item(key = "heading") {
                if (levels.isNotEmpty()) {
                    Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch).clickable(onClickLabel = "Back") {
                        path = path.take(levels.size - 1)
                    }.padding(horizontal = metrics.panelInset), verticalAlignment = Alignment.CenterVertically) {
                        DesignIcon("back", c.muted)
                        Spacer(Modifier.width(metrics.s))
                        T(heading, LocalType.current.heading, modifier = Modifier.semantics { heading() })
                    }
                } else T(heading, LocalType.current.heading, modifier = Modifier
                    .padding(horizontal = if (composer) metrics.composerMenuInset else metrics.panelInset, vertical = if (composer) metrics.composerMenuTitleGap else metrics.s)
                    .semantics { heading() })
            }
            items(rows, key = { it.key }) { (item, depth) ->
                when {
                    item.children.isNotEmpty() && composer ->
                        ActionMenuRow(item.copy(enabled = true), checked, depth) { path = path.take(levels.size) + item.id }
                    item.children.isNotEmpty() -> MenuGroup(item, checked, depth)
                    item.separator -> Box(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset, vertical = metrics.xs)
                        .height(metrics.dp("line", "hairline", 1f)).background(c.rule))
                    else -> ActionMenuRow(item, checked, depth) {
                        onPick(item)
                        if (!(keepOpenOnCheck && item.checked != null)) onDismiss()
                    }
                }
            }
        }
    }
}

@Composable
private fun MenuGroup(item: ActionItem, checked: Boolean, depth: Int) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Row(
        Modifier.fillMaxWidth().heightIn(min = metrics.dp("menu", "header", 24f))
            .padding(start = metrics.panelInset + metrics.s * depth.coerceAtMost(3), end = metrics.panelInset, top = metrics.s)
            .semantics {
                heading()
                item.checked?.let { selected = it }
            },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (checked) MenuCheck(item.checked == true)
        Column {
            T(item.label, LocalType.current.small, c.text)
            item.detail?.let { T(it, LocalType.current.small, c.muted) }
        }
    }
}

@Composable
private fun MenuCheck(checked: Boolean) {
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    Box(Modifier.width(if (composer) metrics.composerMenuCheckSlot else metrics.icon + metrics.s)) {
        if (checked) DesignIcon("check", LocalHird.current.text, size = if (composer) metrics.composerMenuCheck else metrics.icon)
    }
}

@Composable
fun MenuRow(item: ActionItem, onClick: () -> Unit) {
    ActionMenuRow(item, item.checked != null, 0, onClick)
}

@Composable
private fun ActionMenuRow(item: ActionItem, showCheck: Boolean, depth: Int, onClick: () -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val composer = LocalComposerChrome.current
    val rowHeight = if (composer) metrics.touch else if (item.detail == null) metrics.oneLine else metrics.twoLine
    val inset = if (composer) metrics.composerMenuInset else metrics.panelInset
    val pad = if (composer) metrics.s else metrics.xs
    Row(
        Modifier.fillMaxWidth().heightIn(min = maxOf(metrics.touch, rowHeight))
            .clickable(enabled = item.enabled, onClick = onClick)
            .semantics { item.checked?.let { selected = it } }
            .padding(start = inset + metrics.s * depth.coerceAtMost(3), end = inset, top = pad, bottom = pad),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (showCheck || composer) MenuCheck(item.checked == true)
        Column(Modifier.weight(1f)) {
            val color = when {
                !item.enabled -> c.unavailable
                item.danger -> c.failure
                else -> c.text
            }
            val type = LocalType.current.ui
            T(item.label, if (composer) LocalType.current.composerAction else type, color)
            item.detail?.let { T(it, LocalType.current.small, c.muted) }
        }
    }
}

/** A selector has one touch target and draws its label and current value in two tones. */
@Composable
internal fun SelectorRow(
    label: String?,
    value: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    placeholder: Boolean = false,
    onClick: () -> Unit,
) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val rowHeight = if (label.isNullOrEmpty()) metrics.oneLine else metrics.twoLine
    Column(
        Modifier.fillMaxWidth().heightIn(min = maxOf(metrics.touch, rowHeight))
            .clip(RoundedCornerShape(metrics.controlRadius))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .then(modifier).padding(vertical = metrics.xs),
        verticalArrangement = Arrangement.Center,
    ) {
        if (!label.isNullOrEmpty()) T(label, LocalType.current.small, c.muted)
        T(value, LocalType.current.ui, if (!enabled) c.unavailable else if (placeholder) c.muted else c.text)
    }
}

/** `shell.dialog`: title, body, fields, submit and cancel (`MainWindow.Overlays`). */
@Composable
@OptIn(ExperimentalLayoutApi::class)
fun ShellDialog(data: JsonObject, send: (String, Any?) -> Unit) {
    val metrics = LocalMetrics.current
    val c = LocalHird.current
    val id = data["id"].str
    val instance = data["instance"].str
    val values = remember(id, instance, data["fieldRevision"]) { mutableStateMapOf<String, Any?>() }
    val fields = data["fields"].objects
    for (f in fields) {
        val fid = f["id"].str
        if (fid !in values) values[fid] = if (f["type"].str == "check") f["value"].flag() else f["value"].text ?: ""
    }
    // Full width on a phone: dialogs such as Fork carry long previews (A18).
    Dialog(onDismissRequest = { send("dialog.cancel", mapOf("id" to id, "instance" to instance)) },
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.imePadding().padding(horizontal = metrics.m, vertical = metrics.xl)
            .widthIn(max = metrics.dp("depth", "dialogForm", 560f)).fillMaxWidth()
            .clip(RoundedCornerShape(metrics.modalRadius)).background(c.raised)
            .padding(metrics.panelInset).verticalScroll(rememberScrollState())) {
            T(data["title"].str, LocalType.current.title)
            data["body"].text?.let { Spacer(Modifier.height(metrics.m)); T(it, LocalType.current.ui, c.text) }
            if (id == "pullRequest") PullRequestForm(data, id, instance, values, send)
            for (f in fields) {
                val fid = f["id"].str
                val label = f["label"].str
                Spacer(Modifier.height(metrics.m))
                when (f["type"].str) {
                    "check" -> Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch).clickable { values[fid] = !(values[fid] as? Boolean ?: false) }.padding(vertical = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(20.dp).border(1.5.dp, c.muted, RoundedCornerShape(4.dp)), contentAlignment = Alignment.Center) {
                            if (values[fid] == true) Icon(YIcon.Check, c.text, size = 16.dp)
                        }
                        // A tag's colour before its name (the Tags dialog).
                        parseColor(f["color"].text)?.let { Spacer(Modifier.width(metrics.s)); Spacer(Modifier.size(metrics.s).background(it, CircleShape)) }
                        Spacer(Modifier.width(10.dp)); T(label)
                    }
                    "choice" -> {
                        var open by remember(instance, fid) { mutableStateOf(false) }
                        val options = f["options"].objects
                        val current = values[fid] as? String ?: ""
                        val selected = options.firstOrNull { it["id"].str == current }
                        SelectorRow(label, selected?.get("label").text ?: current, enabled = options.isNotEmpty()) { open = true }
                        if (open) ActionSheet(label, options.map { o ->
                            ActionItem(o["id"].str, o["label"].str, !o["disabled"].flag(), o["detail"].text, false, o["id"].str == current, emptyList(), false)
                        }, { open = false }) { choice ->
                            values[fid] = choice.id
                            send("dialog.change", mapOf("id" to id, "instance" to instance, "values" to mapOf(fid to choice.id)))
                        }
                    }
                    "date" -> {
                        var picking by remember(instance, fid) { mutableStateOf(false) }
                        SelectorRow(label, values[fid] as? String ?: "") { picking = true }
                        if (picking) DatePick(values[fid] as? String, f["minDate"].text, { picking = false }) { d ->
                            values[fid] = d
                            send("dialog.change", mapOf("id" to id, "instance" to instance, "values" to mapOf(fid to d)))
                        }
                    }
                    else -> {
                        T(label, LocalType.current.small, c.muted)
                        Spacer(Modifier.height(metrics.xs))
                        BasicTextField(
                            values[fid] as? String ?: "", { v ->
                                values[fid] = v
                                if (f["live"].flag()) send("dialog.change", mapOf("id" to id, "instance" to instance, "values" to mapOf(fid to v)))
                            },
                            textStyle = LocalType.current.ui.copy(color = c.text), cursorBrush = SolidColor(c.text),
                            singleLine = f["type"].str != "multiline",
                            modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.controlRadius)).background(c.input)
                                .heightIn(min = if (f["type"].str == "multiline") metrics.control * 2 else metrics.control)
                                .padding(horizontal = metrics.m, vertical = metrics.s),
                        )
                    }
                }
            }
            DialogExtras(data, id, instance, values, send)
            data["hint"].text?.let { Spacer(Modifier.height(metrics.s)); T(it, LocalType.current.small, c.muted) }
            Spacer(Modifier.height(metrics.l))
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.s, Alignment.End), itemVerticalAlignment = Alignment.CenterVertically) {
                val cancel = if (id in setOf("mode", "ultrafast", "pullRequest", "project", "folderPicker", "newWorktree", "mute", "fork", "quit", "externalLink", "tags")) "Cancel" else "Close"
                val cancelFocus = remember { FocusRequester() }
                if (id == "externalLink") LaunchedEffect(instance) { cancelFocus.requestFocus() }
                // A mode change across a tree of workers: Apply to all beside the default (C14).
                if (id == "mode" && data["workers"] is kotlinx.serialization.json.JsonArray)
                    TextAction("Apply to all") { send("dialog.action", mapOf("id" to id, "instance" to instance, "action" to "all")) }
                if (id != "updateNotice") TextAction(cancel,
                    modifier = if (id == "externalLink") Modifier.focusRequester(cancelFocus) else Modifier) {
                    send("dialog.cancel", mapOf("id" to id, "instance" to instance))
                }
                val submit = data["submit"].str
                val blocked = data["submitBlocked"].text
                if (submit.isNotEmpty()) {
                    PrimaryButton(submit, enabled = blocked == null) {
                        send("dialog.submit", mapOf("id" to id, "instance" to instance, "values" to values.toMap()))
                    }
                }
            }
            data["submitBlocked"].text?.let { T(it, LocalType.current.small, c.muted, modifier = Modifier.padding(top = metrics.xs)) }
        }
    }
}

/** Five-segment usage bar (`UsageMeter`). */
@Composable
fun SegmentBar(segments: List<Double>, near: Boolean, modifier: Modifier = Modifier) {
    val c = LocalHird.current
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        for (s in segments) {
            Box(Modifier.width(13.dp).height(7.dp).clip(RoundedCornerShape(2.dp)).background(c.rule)) {
                val fill = if (near && s > 0) c.warning else c.accent.copy(alpha = 0.85f)
                Box(Modifier.fillMaxWidth(s.toFloat().coerceIn(0f, 1f)).height(7.dp).background(fill))
            }
        }
    }
}

fun parseColor(hex: String?): Color? {
    val h = hex?.removePrefix("#") ?: return null
    return h.toLongOrNull(16)?.let { if (h.length == 6) Color(0xFF000000 or it) else if (h.length == 8) Color(it) else null }
}

/** Create pull request (A19): Into, Title, Description, Draft, Ask the agent. */
@Composable
private fun PullRequestForm(data: JsonObject, id: String, instance: String, values: MutableMap<String, Any?>, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var revision by remember(instance) { mutableStateOf(0L) }
    var title by remember(instance) { mutableStateOf(data["prTitle"].str) }
    var body by remember(instance) { mutableStateOf(data["description"].str) }
    // Earlier snapshots may arrive while the user types: adopt only those at or after our edits.
    val remoteRevision = (data["editRevision"] as? kotlinx.serialization.json.JsonPrimitive)?.content?.toLongOrNull() ?: 0L
    androidx.compose.runtime.LaunchedEffect(data["prTitle"], data["description"], remoteRevision) {
        if (remoteRevision >= revision) { title = data["prTitle"].str; body = data["description"].str }
    }
    if (values["draft"] == null) values["draft"] = data["draft"].flag()
    val busy = data["creating"].flag() || data["writing"].flag()
    fun edit() { revision += 1; send("dialog.change", mapOf("id" to id, "instance" to instance, "editRevision" to revision, "values" to mapOf("title" to title, "body" to body))) }
    var into by remember { mutableStateOf(false) }
    val branches = data["branches"].objects
    Spacer(Modifier.height(metrics.m))
    val base = data["base"].str
    SelectorRow("Into", branches.firstOrNull { it["id"].str == base }?.get("label").text ?: base,
        enabled = !data["creating"].flag() && branches.isNotEmpty()) { into = true }
    if (into) ActionSheet("Into", branches.map { ActionItem(it["id"].str, it["label"].str, true, null, false, it["id"].str == data["base"].str, emptyList(), false) }, { into = false }) {
        send("dialog.change", mapOf("id" to id, "instance" to instance, "values" to mapOf("base" to it.id)))
    }
    for ((label, value, set, lines) in listOf(
        Quad("Title", title, { v: String -> title = v; edit() }, 1),
        Quad("Description", body, { v: String -> body = v; edit() }, 6),
    )) {
        Spacer(Modifier.height(metrics.m))
        T(label, type.small, c.muted)
        BasicTextField(value, set, enabled = !busy, singleLine = lines == 1, textStyle = type.ui.copy(color = c.text), cursorBrush = SolidColor(c.text),
            modifier = Modifier.fillMaxWidth().padding(top = metrics.xs).clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(metrics.m).heightIn(min = if (lines > 1) metrics.prDescriptionHeight else metrics.zero))
    }
    Row(Modifier.fillMaxWidth().padding(top = metrics.s), verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.heightIn(min = metrics.touch).clickable(enabled = !data["creating"].flag()) { values["draft"] = !(values["draft"] as? Boolean ?: false) }.padding(vertical = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(20.dp).border(1.5.dp, c.muted, RoundedCornerShape(4.dp)), contentAlignment = Alignment.Center) { if (values["draft"] == true) Icon(YIcon.Check, c.text, size = 16.dp) }
            Spacer(Modifier.width(metrics.s)); T("Draft")
        }
        Spacer(Modifier.weight(1f))
        TextAction("Ask the agent to write it", data["askBlocked"].text == null) { send("dialog.askAgent", mapOf("id" to id, "instance" to instance)) }
    }
    data["askBlocked"].text?.let { T(it, type.small, c.muted) }
    if (data["loading"].flag()) T("Reading the branch…", type.small, c.muted)
    data["agentStatus"].text?.let { T(it, type.small, if (data["agentFailed"].flag()) c.failure else c.muted) }
    data["notice"].text?.let { T(it, type.small, c.muted) }
    data["warning"].text?.let { T(it, type.small, c.warning) }
    data["error"].text?.let { T(it, type.small, c.failure) }
}

private data class Quad<A, B, C, D>(val a: A, val b: B, val c: C, val d: D)

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun DatePick(value: String?, minDate: String?, onDismiss: () -> Unit, onPick: (String) -> Unit) {
    val c = LocalHird.current
    fun millis(d: String?) = d?.let { runCatching { java.time.LocalDate.parse(it).atStartOfDay(java.time.ZoneOffset.UTC).toInstant().toEpochMilli() }.getOrNull() }
    val min = millis(minDate)
    val state = androidx.compose.material3.rememberDatePickerState(initialSelectedDateMillis = millis(value),
        selectableDates = object : androidx.compose.material3.SelectableDates {
            override fun isSelectableDate(utcTimeMillis: Long) = min == null || utcTimeMillis >= min
        })
    val colors = androidx.compose.material3.DatePickerDefaults.colors(containerColor = c.raised, titleContentColor = c.muted, headlineContentColor = c.text,
        weekdayContentColor = c.muted, dayContentColor = c.text, selectedDayContainerColor = c.accent, selectedDayContentColor = c.onAccent,
        todayContentColor = c.text, todayDateBorderColor = c.focus, disabledDayContentColor = c.muted.copy(alpha = 0.4f), navigationContentColor = c.text,
        yearContentColor = c.text, selectedYearContainerColor = c.accent, selectedYearContentColor = c.onAccent, currentYearContentColor = c.text)
    androidx.compose.material3.DatePickerDialog(onDismissRequest = onDismiss, colors = colors,
        confirmButton = { TextAction("OK") {
            state.selectedDateMillis?.let { onPick(java.time.Instant.ofEpochMilli(it).atZone(java.time.ZoneOffset.UTC).toLocalDate().toString()) }
            onDismiss()
        } },
        dismissButton = { TextAction("Cancel", onClick = onDismiss) }) {
        androidx.compose.material3.DatePicker(state, colors = colors, showModeToggle = false)
    }
}

/** Dialog extras: the workers a change reaches, auxiliary actions, and a folder browser. */
@Composable
private fun DialogExtras(data: JsonObject, id: String, instance: String, values: Map<String, Any?>, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val type = LocalType.current
    fun act(item: JsonObject) = send("dialog.action", mapOf("id" to id, "instance" to instance, "action" to item["id"].str,
        "path" to item["path"].str, "values" to values.toMap()))
    (data["workers"] as? kotlinx.serialization.json.JsonArray)?.let { workers ->
        var open by remember { mutableStateOf(false) }
        TextAction(if (open) "Hide workers" else "Show workers (${workers.size})", style = type.small) { open = !open }
        if (open) for (w in workers) T(w.str, type.small, c.muted, modifier = Modifier.padding(start = metrics.m))
    }
    val aux = data["auxiliaryActions"].objects
    if (aux.isNotEmpty()) Row(Modifier.horizontalScroll(rememberScrollState())) {
        for (a in aux) TextAction(a["label"].str, a["enabled"].flag(), style = type.small) { act(a) }
    }
    data["folders"].obj()?.let { folders ->
        Spacer(Modifier.height(metrics.xs))
        folders["text"].text?.let { T(it, type.small, c.muted) }
        Column(Modifier.fillMaxWidth().heightIn(max = 200.dp).verticalScroll(rememberScrollState())) {
            for (e in folders["entries"].objects) Row(Modifier.fillMaxWidth().clickable(enabled = e["enabled"].flag()) { act(e) }.heightIn(min = metrics.touch).padding(horizontal = metrics.xs),
                verticalAlignment = Alignment.CenterVertically) { T(e["label"].str, type.mono, if (e["enabled"].flag()) c.text else c.muted, maxLines = 1) }
        }
        folders["hint"].text?.let { T(it, type.small, c.muted) }
    }
}
