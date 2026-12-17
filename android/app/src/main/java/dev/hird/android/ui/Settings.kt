package dev.hird.android.ui

import android.app.TimePickerDialog
import androidx.activity.compose.BackHandler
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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.obj
import dev.hird.android.core.objects
import dev.hird.android.core.scalar
import dev.hird.android.core.str
import dev.hird.android.core.text
import java.util.Locale
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

private fun title(id: String) = id.replaceFirstChar { it.uppercase() }

/**
 * Settings (A27/A28), drawn from the `settings` view as `SettingsView` draws it. At compact width
 * the page list is its own screen; a page has Back and its name. Commands: `settings.page{id}`,
 * `settings.action{id, values?}`, `settings.close`.
 */
@Composable
fun SettingsScreen(
    view: JsonElement?,
    send: (String, Any?) -> Unit,
    onChangeHub: () -> Unit,
    keepScreenOn: Boolean,
    onKeepScreenOnChange: (Boolean) -> Unit,
) = SettingsTypography {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val mode = view["mode"].str
    // Hubs has its own native selector below the shared pages.
    val pages = view["pages"].objects.map { it["id"].str }.filterNot { it == "hubs" }
    val page = view["page"].str.lowercase().takeIf { it in pages } ?: "targets"
    var onPage by rememberSaveable { mutableStateOf(page == "browsers") }
    val close = { send("settings.close", null) }
    val settings = mode != "firstRun" && mode != "updateNeeded"
    val showPages = settings && (!metrics.compact || !onPage && projectIconDialog(view) == null)
    fun back() {
        if (settings && metrics.compact && onPage) onPage = false
        else if (view["closeAllowed"].flag(true)) close()
    }
    BackHandler(onBack = ::back)
    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding()
        .navigationBarsPadding().imePadding().padding(bottom = metrics.m)) {
        Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch).padding(horizontal = metrics.xs),
            verticalAlignment = Alignment.CenterVertically) {
            if ((settings && view["closeAllowed"].flag(true)) || (metrics.compact && onPage)) {
                IconButton(YIcon.Back, "Back", size = metrics.actionIcon, onClick = ::back)
            }
            T(when {
                !settings -> if (mode == "firstRun") "HIRD" else "Update HIRD"
                showPages -> "Settings"
                else -> view["title"].text ?: title(page)
            }, type.title, modifier = Modifier.padding(horizontal = metrics.s))
        }
        Row(Modifier.weight(1f).fillMaxWidth()) {
            if (showPages) {
                val nav = if (metrics.compact) Modifier.fillMaxWidth() else Modifier.width(metrics.dp("settings", "navWidth", 220f))
                Column(nav.verticalScroll(rememberScrollState()).padding(bottom = metrics.l)) {
                    val inset = metrics.dp("settings", "navContentEdge", 20f)
                    val labels = view["pages"].objects.associate { it["id"].str to it["label"].str }
                    for (p in pages) {
                        val selected = !metrics.compact && p == page
                        Row(Modifier.fillMaxWidth().heightIn(min = maxOf(metrics.oneLine, metrics.touch))
                            .background(if (selected) c.selected else androidx.compose.ui.graphics.Color.Transparent)
                            .clickable { send("settings.page", mapOf("id" to p)); onPage = true }
                            .semantics { if (!metrics.compact) this.selected = selected }
                            .padding(horizontal = inset),
                            verticalAlignment = Alignment.CenterVertically) {
                            T(labels[p] ?: title(p), type.ui)
                        }
                    }
                    Spacer(Modifier.height(metrics.m))
                    val rt = dev.hird.android.core.HirdRuntime
                    val hub = rt.selected?.let { sel ->
                        val count = rt.running.size
                        when {
                            sel.hub == null -> "Running the demo"
                            count > 1 -> "$count hubs · showing ${sel.name}"
                            else -> "Connected to ${if (sel.saved?.label != null) sel.fullName else sel.saved?.address}"
                        }
                    }
                    if (hub == null) {
                        TextAction("Hubs…", modifier = Modifier.padding(horizontal = inset - metrics.m), onClick = onChangeHub)
                    } else SelectorRow("Hubs…", hub, Modifier.padding(horizontal = inset), onClick = onChangeHub)
                    UpdatesRow()
                    VoiceLanguageRow(view["phoneVoiceLanguage"])
                    LeftOffRow()
                    KeepScreenOnRow(keepScreenOn, onKeepScreenOnChange)
                }
            }
            if (!showPages || !metrics.compact) {
                Box(Modifier.weight(1f).padding(start = if (showPages) metrics.s else metrics.xs)) {
                    SettingsPage(view, send, if (showPages) view["title"].text ?: title(page) else null, updatesInNavigation = showPages)
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SettingsPage(view: JsonElement?, send: (String, Any?) -> Unit, pageTitle: String?, updatesInNavigation: Boolean) {
    val metrics = LocalMetrics.current
    val c = LocalHird.current
    val type = LocalType.current
    // Drafts of text fields, by "section/row/field", included when a submit action runs.
    val drafts = remember(view["page"].str) { mutableStateMapOf<String, String>() }
    val updateRequired = view["mode"].str == "updateNeeded"
    projectIconDialog(view)?.let { row ->
        androidx.compose.ui.window.Dialog(onDismissRequest = { send("settings.action", mapOf("id" to "projects.closeIcon")) }) {
            Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.modalRadius)).background(c.raised)
                .padding(metrics.panelInset).heightIn(max = 600.dp)) {
                val entries = projectIconBrowserEntries(row)
                if (entries.isNotEmpty()) {
                    T(row["label"].str, type.title)
                    row["detail"].text?.let { T(it, type.small, c.muted) }
                    androidx.compose.foundation.lazy.LazyColumn(Modifier.weight(1f, fill = false).fillMaxWidth()) {
                        items(entries.size) { i ->
                            val a = entries[i]
                            Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch)
                                .clickable(enabled = a["enabled"].flag(true)) {
                                    send("settings.action", mapOf("id" to a["id"].str,
                                        "values" to mapOf("flowSerial" to a["values"]["flowSerial"].scalar?.toLongOrNull())))
                                }.padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically) {
                                T(a["label"].str, type.ui, if(a["enabled"].flag(true)) c.text else c.muted)
                            }
                        }
                    }
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                        for (a in row["actions"].objects) SettingsAction(a, null, send)
                    }
                } else {
                    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
                        SettingsRow(row, "icon-dialog/${row["id"].str}/", drafts, send)
                    }
                }
                TextAction("Close") { send("settings.action", mapOf("id" to "projects.closeIcon")) }
            }
        }
    }
    if (view["mode"].str != "firstRun") {
        // Pages can be long (Keyboard has a row per binding): compose only what is on screen.
        androidx.compose.foundation.lazy.LazyColumn(Modifier.widthIn(max = metrics.dp("shell", "columnMax", 800f)).fillMaxWidth(),
            contentPadding = androidx.compose.foundation.layout.PaddingValues(start = metrics.panelInset, end = metrics.panelInset, bottom = metrics.xl)) {
            pageTitle?.let { item("pageTitle") { T(it, type.title, modifier = Modifier.padding(bottom = metrics.s)) } }
            view["detail"].text?.let { d -> item("detail") { T(d, type.ui, c.muted, modifier = Modifier.padding(top = metrics.xs)) } }
            val top = view["actions"].objects
            if (top.isNotEmpty()) item("actions") {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                    for (a in top) {
                        SettingsAction(a, null, send, primary = view["mode"].str != "settings")
                        if (!a["enabled"].flag(true)) DisabledActionReason(a)
                    }
                }
            }
            if (updateRequired) item("required-update") { UpdatesRow(required = true, inset = metrics.zero) }
            if (view["page"].str == "advanced") item("phone-battery") { BatteryGuidance(permanent = true) }
            for (section in view["sections"].objects) {
                val sid = section["id"].str
                val sectionActions = section["actions"].objects
                val rows = section["rows"].objects.filterNot { row ->
                    val id = row["id"].str
                    val reportsUpdates = updateRequired && sid == "updates" ||
                        updatesInNavigation && view["page"].str == "advanced" && sid == "hub"
                    reportsUpdates && (id == "pc" || id == "windowUpdate" || id.startsWith("daemonUpdate:"))
                }
                item("s:$sid") {
                    Column(Modifier.padding(top = metrics.xl, bottom = metrics.s)) {
                        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
                            itemVerticalAlignment = Alignment.CenterVertically) {
                            section["title"].text?.takeIf(String::isNotEmpty)?.let { T(it, type.heading) }
                            if (sectionActions.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                                for (a in sectionActions) SettingsAction(a, null, send, primary = section["kind"].str == "panel")
                            }
                        }
                        section["detail"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = metrics.xs)) }
                        for (a in sectionActions) if (!a["enabled"].flag(true)) DisabledActionReason(a)
                    }
                }
                val cards = section["cards"].objects
                if (cards.isNotEmpty()) item("c:$sid") { ThemeSwatches(cards, send) }
                for (row in rows) item("r:$sid/${row["id"].str}") {
                    SettingsRow(row, "$sid/${row["id"].str}/", drafts, send)
                }
            }
            if (view["page"].str == "advanced") {
                val events = dev.hird.android.core.HirdRuntime.selected?.diagnostics?.timeline?.sortedBy { it.atMs }
                if (events != null) {
                    item("connection-history") {
                        Column(Modifier.fillMaxWidth().padding(top = metrics.xl, bottom = metrics.s)) {
                            T("Phone connection history", type.heading)
                            T("Up to 128 events for this hub, newest first. Times are local to this phone. HIRD shares this history with the hub on reconnect or request.", type.small, c.muted)
                        }
                    }
                    items(events.size) { index ->
                        val event = events[events.lastIndex - index]
                        val time = remember(event.atMs) {
                            java.text.SimpleDateFormat("MMM d HH:mm:ss.SSS", Locale.getDefault()).format(java.util.Date(event.atMs))
                        }
                        Column(Modifier.fillMaxWidth().padding(vertical = metrics.xs)) {
                            T(time, type.small, c.muted)
                            T(event.description(), type.ui)
                        }
                    }
                }
            }
            if (view["page"].str == "advanced" && android.os.Build.VERSION.SDK_INT >= 34) item("phone-call-display") {
                val context = LocalContext.current
                Column(Modifier.fillMaxWidth().padding(top = metrics.xl)) {
                    T("Incoming call display", type.heading)
                    T("Android controls whether HIRD can show a full-screen ringing call when the phone is locked. This setting belongs only to this phone.", type.small, c.muted)
                    val manager = context.getSystemService(android.app.NotificationManager::class.java)
                    TextAction(if (manager.canUseFullScreenIntent()) "Manage full-screen calls" else "Allow full-screen calls") {
                        runCatching {
                            context.startActivity(android.content.Intent(android.provider.Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT,
                                android.net.Uri.parse("package:${context.packageName}")))
                        }
                    }
                }
            }
            view["footer"].text?.let { f -> item("footer") { T(f, type.small, c.muted, modifier = Modifier.padding(top = metrics.xl)) } }
        }
        return
    }
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = metrics.panelInset).padding(bottom = metrics.xl)) {
        view["detail"].text?.let { T(it, type.ui, c.muted, modifier = Modifier.padding(top = metrics.xs)) }
        val top = view["actions"].objects
        if (top.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) { for (a in top) SettingsAction(a, null, send) }
        for (section in view["sections"].objects) {
            Spacer(Modifier.height(metrics.m))
            // First run stacks its sections as cards (A15); Settings keeps them on the canvas.
            Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.cardRadius)).background(c.raised).padding(metrics.panelInset)) {
            section["title"].text?.let { T(it, type.heading, c.tone(section["tone"].text, c.text)) }
            section["detail"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = metrics.hair)) }
            for (row in section["rows"].objects) SettingsRow(row, section["id"].str + "/" + row["id"].str + "/", drafts, send)
            val sectionActions = section["actions"].objects
            if (sectionActions.isNotEmpty()) FlowRow(Modifier.padding(top = metrics.s), horizontalArrangement = Arrangement.spacedBy(metrics.xs), verticalArrangement = Arrangement.spacedBy(metrics.xs)) {
                for (a in sectionActions) SettingsAction(a, null, send)
            }
            }
        }
        view["footer"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = metrics.xl)) }
    }
}


/** Shared setting row: name and detail, status, quiet actions, and the trailing control. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SettingsRow(row: JsonObject, prefix: String, drafts: MutableMap<String, String>, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val actions = row["actions"].objects
    val fields = row["fields"].objects
    val toggles = actions.filter { it["kind"].text == "toggle" }
    val toggle = toggles.singleOrNull()?.takeIf { actions.size == 1 || it["iconOnly"].flag() || row["bold"].flag() }
    val rest = actions.filter { it != toggle && it["kind"].text != "toggle" }
    val label = row["label"].text ?: toggle?.get("label").text
    val detail = row["detail"].text
    val status = row["status"].text
    val form = row["layout"].text == "form"
    val projectRow = row["projectIcon"]["name"].text != null
    val fieldValues = fields.associate { it["id"].str to (drafts[prefix + it["id"].str] ?: it["value"].scalar ?: "") }
    val hasFieldChanges = fields.any { (it["value"].scalar ?: "") != fieldValues[it["id"].str] }
    val execute: (JsonObject, String, Any?) -> Unit = { action, command, payload ->
        if (action["submit"].flag() || action["cancel"].flag()) {
            fields.filter { it["type"].text == "password" }.forEach { drafts.remove(prefix + it["id"].str) }
        }
        if (action["resetFields"].flag()) fields.forEach { drafts.remove(prefix + it["id"].str) }
        send(command, payload)
    }
    // A secret field's keyboard Done sends the row's one submit action (a pasted sign-in code,
    // P633): with the keyboard open, the button below the field is out of sight.
    val submitOnDone: (() -> Unit)? = rest.singleOrNull { it["submit"].flag() && it["enabled"].flag(true) }?.let { a ->
        {
            val v = LinkedHashMap<String, Any?>()
            a["values"].obj?.forEach { (k, x) -> v[k] = (x.takeUnless { it == JsonNull } as? JsonPrimitive)?.let { p -> if (p.isString) p.content else p.content.toBooleanStrictOrNull() ?: p.content.toLongOrNull() ?: p.content } }
            v.putAll(fieldValues)
            execute(a, "settings.action", mapOf("id" to a["id"].str, "values" to v))
        }
    }
    val actionButtons: @Composable () -> Unit = {
        for (action in rest) SettingsAction(action, fieldValues,
            { command, payload -> execute(action, command, payload) },
            primary = form, allow = !action["requireChange"].flag() || hasFieldChanges)
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = maxWidth
        val measurer = rememberTextMeasurer()
        val density = LocalDensity.current
        // Row gives unweighted actions their preferred widths before the weighted name.
        // Measure the same text style and horizontal padding as TextAction, including font
        // scaling, and reserve the gaps and project icon before deciding to inline.
        val cluster = rest.fold(metrics.zero) { total, action ->
            val textWidth = with(density) { measurer.measure(action["label"].str, style = type.ui).size.width.toDp() }
            total + textWidth + metrics.m * 2 + metrics.s
        } + (if (toggle == null) metrics.zero else metrics.touch + metrics.s) +
            (if (projectRow) metrics.xxl + metrics.s else metrics.zero)
        val nameColumn = metrics.dp("settings", "nameColumnMin", 200f)
        val inline = fields.isEmpty() && !form && width >= nameColumn + cluster
        val inlineStatus = inline && width >= nameColumn * 2 + cluster + metrics.s
        val flow = if (form) Modifier.clip(RoundedCornerShape(metrics.cardRadius)).background(c.panel).padding(metrics.panelInset) else Modifier
        Column(flow.fillMaxWidth().padding(bottom = metrics.xs)) {
            if (label != null || detail != null || status != null || (inline && rest.isNotEmpty())) {
                val rowHeight = if (label != null && detail != null) metrics.twoLine else metrics.oneLine
                val rowModifier = if (label == null && status == null && toggle == null && !inline) Modifier else Modifier.heightIn(min = rowHeight)
                Row(rowModifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                    ProjectIcon(row["projectIcon"], metrics.xxl, send)
                    Column(Modifier.weight(1f)) {
                        if (projectRow) {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                                label?.let { T(it, type.rowTitle, c.text, maxLines = 1, modifier = Modifier.weight(1f)) }
                                if (!inlineStatus && status != null) T(status, type.small, c.muted, maxLines = 1)
                            }
                            detail?.let { T(it, type.small, c.muted, maxLines = 1) }
                        } else {
                            label?.let { T(it, if (row["bold"].flag()) type.rowTitle else type.ui, if (row["dimmed"].flag()) c.muted else c.text) }
                            detail?.let { T(it, type.small, c.muted) }
                        }
                        if (!projectRow && !inlineStatus && status != null) {
                            T(status, type.ui, c.tone(row["tone"].text, c.text), modifier = Modifier.padding(top = metrics.xs))
                        }
                    }
                    if (inlineStatus && status != null) {
                        T(status, type.ui, c.tone(row["tone"].text, c.text), modifier = Modifier.widthIn(max = nameColumn))
                    }
                    if (inline) actionButtons()
                    if ((inline || rest.isEmpty()) && toggle != null) SettingsAction(toggle, fieldValues, send)
                }
            }
            if (row["activeProjectIcon"]["name"].text != null) {
                Row(horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                    T("Current icon", type.small, c.muted)
                    ProjectIcon(row["activeProjectIcon"], 32.dp, send)
                }
            }
            val previews = row["projectPreviews"].objects
            if (previews.isNotEmpty()) ProjectIconPreviews(previews)
            for (field in fields) SettingsField(field, prefix, drafts, send, submitOnDone)
            row["fontSample"].text?.let {
                T(it, if (row["codeFontSample"].flag()) type.mono else type.prose, modifier = Modifier.padding(vertical = metrics.s))
            }
            for (action in toggles.filterNot { it == toggle }) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    T(action["label"].str, type.ui, modifier = Modifier.weight(1f))
                    SettingsAction(action, fieldValues, send)
                }
            }
            if (!inline && rest.isNotEmpty()) {
                FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.xs, Alignment.End),
                    itemVerticalAlignment = Alignment.CenterVertically) {
                    actionButtons()
                    if (toggle != null) SettingsAction(toggle, fieldValues, send)
                }
            }
            for (action in actions.filter { !it["enabled"].flag(true) }) {
                DisabledActionReason(action)
            }
        }
    }
}

@Composable
private fun DisabledActionReason(action: JsonObject) {
    action["detail"].text?.takeIf(String::isNotBlank)?.let { T("${action["label"].str} · $it", LocalType.current.small, LocalHird.current.muted) }
}

/** An action: `toggle` (switch; sends the new `checked`), `primary`, `copy`, a menu, or text. */
@Composable
private fun SettingsAction(a: JsonObject, fields: Map<String, String>?, send: (String, Any?) -> Unit, primary: Boolean = true, allow: Boolean = true) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val clipboard = LocalClipboardManager.current
    val enabled = allow && a["enabled"].flag(true)
    val id = a["id"].str
    var menu by remember(id) { mutableStateOf(false) }
    // An action that asks first (`confirm`): the dialog sends it, Cancel does nothing.
    val confirm = dev.hird.android.core.ActionConfirm.parse(a)
    var confirming by remember(id) { mutableStateOf<Pair<dev.hird.android.core.ActionConfirm, Map<String, Any?>>?>(null) }
    fun values(extra: Map<String, Any?> = emptyMap()): Map<String, Any?> {
        val v = LinkedHashMap<String, Any?>()
        a["values"].obj?.forEach { (k, x) -> v[k] = (x.takeUnless { it == JsonNull } as? JsonPrimitive)?.let { p -> if (p.isString) p.content else p.content.toBooleanStrictOrNull() ?: p.content.toLongOrNull() ?: p.content } }
        if (a["submit"].flag() && fields != null) v.putAll(fields)
        v.putAll(extra)
        return v
    }
    fun dispatch(v: Map<String, Any?>) {
        send("settings.action", if (v.isEmpty()) mapOf("id" to id) else mapOf("id" to id, "values" to v))
    }
    fun run(extra: Map<String, Any?> = emptyMap()) {
        if (confirm != null) confirming = confirm to values(extra) else dispatch(values(extra))
    }
    val pending = confirming
    if (pending != null) {
        val shown = pending.first
        val type = LocalType.current
        androidx.compose.ui.window.Dialog(onDismissRequest = { confirming = null }) {
            Column(Modifier.clip(RoundedCornerShape(metrics.modalRadius)).background(c.raised).padding(metrics.panelInset)) {
                T(shown.title, type.title)
                if (shown.text.isNotEmpty()) Column(Modifier.heightIn(max = 280.dp).verticalScroll(rememberScrollState())) {
                    T(shown.text, type.ui, c.muted, modifier = Modifier.padding(top = metrics.s))
                }
                Row(Modifier.fillMaxWidth().padding(top = metrics.l), horizontalArrangement = Arrangement.End) {
                    val cancelFocus = remember { androidx.compose.ui.focus.FocusRequester() }
                    androidx.compose.runtime.LaunchedEffect(Unit) { runCatching { cancelFocus.requestFocus() } }
                    TextAction("Cancel", modifier = Modifier.focusRequester(cancelFocus)) { confirming = null }
                    if (a["kind"].text == "danger") {
                        TextAction(shown.ok, enabled = enabled, color = c.failure) { confirming = null; dispatch(pending.second) }
                    } else {
                        PrimaryButton(shown.ok, enabled = enabled) { confirming = null; dispatch(pending.second) }
                    }
                }
            }
        }
    }
    when {
        a["kind"].text == "toggle" -> {
            val on = a["checked"].flag()
            Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
                .toggleable(value = on, enabled = enabled, role = Role.Switch) { run(mapOf("checked" to it)) }
                .semantics { contentDescription = a["label"].str }, contentAlignment = Alignment.Center) {
                Switch(on, enabled)
            }
        }
        a["children"].objects.isNotEmpty() -> {
            TextAction(a["label"].str, enabled) { menu = true }
            if (menu) ActionSheet(a["menuTitle"].text ?: a["label"].str, ActionItem.list(a["children"]), { menu = false }) { child -> send("settings.action", mapOf("id" to child.id)) }
        }
        a["kind"].text == "copy" -> TextAction(a["label"].str, enabled) { a["text"].text?.let { clipboard.setText(AnnotatedString(it)) } ?: run() }
        primary && (a["kind"].text == "primary" || a["default"].flag()) -> PrimaryButton(a["label"].str, enabled) { run() }
        else -> TextAction(a["label"].str, enabled, color = if (a["kind"].text == "danger") c.failure else c.text) { run() }
    }
}

/** A neutral switch: the track in primary text when on (no accent colour). */
@Composable
internal fun Switch(on: Boolean, enabled: Boolean) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val track = if (on) c.accent else c.rule
    val width = metrics.dp("control", "toggleW", 32f)
    val height = metrics.dp("control", "toggleH", 18f)
    val pill = RoundedCornerShape(percent = 50)
    Box(Modifier.width(width).height(height).clip(pill).background(track.copy(alpha = if (enabled) 1f else 0.45f)).padding(metrics.hair),
        contentAlignment = if (on) Alignment.CenterEnd else Alignment.CenterStart) {
        Box(Modifier.size(height - metrics.hair * 2).clip(pill).background(if (on) c.onAccent else c.muted))
    }
}

@Composable
private fun SettingsField(f: JsonObject, prefix: String, drafts: MutableMap<String, String>, send: (String, Any?) -> Unit, onDone: (() -> Unit)? = null) {
    val c = LocalHird.current
    val type = LocalType.current
    val id = f["id"].str
    val action = f["action"].text
    val metrics = LocalMetrics.current
    val value = drafts[prefix + id] ?: f["value"].scalar ?: ""
    val kind = f["type"].text ?: "text"
    var sheet by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().padding(top = metrics.xs)) {
        if (kind !in listOf("choice", "menu", "time")) f["label"].text?.let { T(it, type.small, c.muted) }
        when (kind) {
            "radio" -> for (option in f["options"].objects) {
                val oid = option["id"].str
                MenuRow(ActionItem(oid, option["label"].str, option["enabled"].flag(true) && action != null,
                    option["detail"].text, false, oid == value, emptyList(), false)) {
                    send("settings.action", mapOf("id" to action, "values" to mapOf(id to oid)))
                }
            }
            "choice", "menu" -> {
                val options = f["options"].objects
                val current = options.firstOrNull { it["id"].str == value }?.get("label").text ?: value
                SelectorRow(f["label"].text, current, enabled = options.isNotEmpty() && f["enabled"].flag(true)) { sheet = true }
                if (sheet) {
                    val items = remember(options, value) { options.map {
                        ActionItem(it["id"].str, it["label"].str, it["enabled"].flag(true),
                            it["detail"].text, false, it["id"].str == value, emptyList(), false)
                    } }
                    val pick: (ActionItem) -> Unit = { option ->
                        if (action != null) send("settings.action", mapOf("id" to action, "values" to mapOf(id to option.id)))
                        else drafts[prefix + id] = option.id
                    }
                    if (f["searchable"].flag()) SearchableSettingSheet(f["label"].str, items, { sheet = false }, pick)
                    else ActionSheet(f["label"].text, items, { sheet = false }, onPick = pick)
                }
            }
            "time" -> TimeSettingField(f["label"].str, value, f["enabled"].flag(true)) {
                drafts[prefix + id] = it
            }
            // A key binding is recorded by pressing it: tap the key cap, press the
            // chord. Esc cancels; Backspace or Delete clears. Without a hardware keyboard there is
            // nothing to press, so the binding is only shown.
            "progress" -> {
                // `value` is a percentage, or null while it is unknown.
                val pct = (f["value"] as? JsonPrimitive)?.content?.toDoubleOrNull()
                Box(Modifier.padding(top = 6.dp).fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)).background(c.rule)) {
                    if (pct != null) Box(Modifier.fillMaxWidth((pct / 100).toFloat().coerceIn(0f, 1f)).height(6.dp).background(c.accent))
                }
            }
            "shortcut" -> ShortcutField(value, f["placeholder"].text, action) { values -> if (action != null) send("settings.action", mapOf("id" to action, "values" to values)) }
            else -> {
                val secret = f["type"].text == "password"
                // A live field (a list's filter) sends its action on every edit.
                BasicTextField(
                    drafts[prefix + id] ?: value, {
                        drafts[prefix + id] = it
                        if (f["live"].flag() && action != null) send("settings.action", mapOf("id" to action, "values" to mapOf(id to it)))
                    },
                    singleLine = f["type"].text != "textarea", textStyle = (if (f["type"].text == "code") type.mono else type.ui).copy(color = c.text),
                    cursorBrush = SolidColor(c.text), visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
                    // A secret is typed on a password keyboard: no suggestions, nothing learned.
                    keyboardOptions = if (secret) KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false,
                        imeAction = if (onDone != null) ImeAction.Done else ImeAction.Default) else KeyboardOptions.Default,
                    keyboardActions = if (secret && onDone != null) KeyboardActions(onDone = { onDone() }) else KeyboardActions.Default,
                    modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).heightIn(min = if (kind == "textarea") metrics.control * 2 else metrics.control).padding(horizontal = metrics.m, vertical = metrics.s),
                )
                f["placeholder"].text?.takeIf { (drafts[prefix + id] ?: value).isEmpty() }?.let { T(it, type.small, c.muted) }
            }
        }
        f["detail"].text?.takeIf(String::isNotBlank)?.let { T(it, type.small, c.muted) }
        val invalidPort = f["validation"].text == "port" &&
            (drafts[prefix + id] ?: value).trim().toIntOrNull()?.let { it in 1..65535 } != true
        val error = f["error"].text ?: if (invalidPort) "Enter a port between 1 and 65535." else null
        error?.let { T(it, type.small, c.failure) }
    }
}

@Composable
private fun SearchableSettingSheet(title: String, options: List<ActionItem>, dismiss: () -> Unit, pick: (ActionItem) -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val type = LocalType.current
    var query by remember { mutableStateOf("") }
    val filtered = remember(options, query) {
        val needle = query.trim()
        options.filter { it.label.contains(needle, ignoreCase = true) || it.id.contains(needle, ignoreCase = true) }
    }
    HirdSheet(dismiss) {
        T(title, type.heading, modifier = Modifier.padding(horizontal = metrics.panelInset))
        BasicTextField(query, { query = it }, singleLine = true, textStyle = type.ui.copy(color = c.text),
            cursorBrush = SolidColor(c.text),
            modifier = Modifier.fillMaxWidth().padding(metrics.panelInset)
                .clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(metrics.s)
                .semantics { contentDescription = "Search time zones" },
            decorationBox = { field ->
                Box {
                    if (query.isEmpty()) T("Search time zones", type.ui, c.muted)
                    field()
                }
            })
        if (filtered.isEmpty()) T("No matching time zones.", type.small, c.muted,
            modifier = Modifier.padding(metrics.panelInset))
        androidx.compose.foundation.lazy.LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding().imePadding()) {
            items(filtered.size) { index ->
                val option = filtered[index]
                MenuRow(option) { pick(option); dismiss() }
            }
        }
    }
}

@Composable
private fun TimeSettingField(label: String, value: String, enabled: Boolean, onPick: (String) -> Unit) {
    val context = LocalContext.current
    var open by remember { mutableStateOf(false) }
    SelectorRow(label, value, enabled = enabled) { open = true }
    if (open && enabled) {
        DisposableEffect(context) {
            val hour = value.substringBefore(':').toIntOrNull() ?: 0
            val minute = value.substringAfter(':').toIntOrNull() ?: 0
            val dialog = TimePickerDialog(context, { _, h, m ->
                onPick(String.format(Locale.ROOT, "%02d:%02d", h, m))
            }, hour, minute, true)
            dialog.setTitle(label)
            dialog.setOnDismissListener { open = false }
            dialog.show()
            onDispose {
                dialog.setOnDismissListener(null)
                dialog.dismiss()
            }
        }
    }
}

@Composable
private fun ShortcutField(value: String, placeholder: String?, action: String?, record: (Map<String, Any?>) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val hardKeys = androidx.compose.ui.platform.LocalConfiguration.current.keyboard == android.content.res.Configuration.KEYBOARD_QWERTY
    var capturing by remember { mutableStateOf(false) }
    val focus = remember { androidx.compose.ui.focus.FocusRequester() }
    androidx.compose.runtime.LaunchedEffect(capturing) { if (capturing) runCatching { focus.requestFocus() } }
    val label = when {
        capturing -> "Press a key…  Esc cancels"
        value.isNotEmpty() -> value
        else -> placeholder ?: "Add a key"
    }
    Box(
        Modifier.fillMaxWidth().heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
            .background(if (capturing) c.input else androidx.compose.ui.graphics.Color.Transparent)
            .focusRequester(focus).clickable(enabled = hardKeys && action != null) { capturing = !capturing }
            .onPreviewKeyEvent { e ->
                if (!capturing) return@onPreviewKeyEvent false
                if (e.type != androidx.compose.ui.input.key.KeyEventType.KeyDown) return@onPreviewKeyEvent true
                val native = e.nativeKeyEvent
                if (native.repeatCount > 0) return@onPreviewKeyEvent true
                val plain = !native.isCtrlPressed && !native.isAltPressed && !native.isShiftPressed && !native.isMetaPressed
                when {
                    native.keyCode == android.view.KeyEvent.KEYCODE_ESCAPE && plain -> capturing = false
                    (native.keyCode == android.view.KeyEvent.KEYCODE_DEL || native.keyCode == android.view.KeyEvent.KEYCODE_FORWARD_DEL) && plain -> {
                        capturing = false; record(chord("", native))
                    }
                    else -> canonicalKey(native)?.let { capturing = false; record(chord(it, native)) }
                }
                true
            }
            .padding(horizontal = metrics.s),
        contentAlignment = Alignment.CenterStart,
    ) { T(label, type.mono, if (capturing) c.text else if (value.isEmpty()) c.muted else c.text) }
}

private fun chord(key: String, e: android.view.KeyEvent) = mapOf(
    "key" to key, "ctrl" to e.isCtrlPressed, "alt" to e.isAltPressed, "shift" to e.isShiftPressed, "command" to e.isMetaPressed,
)

/** Maps Android key codes to canonical shortcut names. Modifiers alone are not keys. */
private fun canonicalKey(e: android.view.KeyEvent): String? {
    val k = e.keyCode
    return when (k) {
        in android.view.KeyEvent.KEYCODE_A..android.view.KeyEvent.KEYCODE_Z -> ('A' + (k - android.view.KeyEvent.KEYCODE_A)).toString()
        in android.view.KeyEvent.KEYCODE_0..android.view.KeyEvent.KEYCODE_9 -> (k - android.view.KeyEvent.KEYCODE_0).toString()
        in android.view.KeyEvent.KEYCODE_NUMPAD_0..android.view.KeyEvent.KEYCODE_NUMPAD_9 -> (k - android.view.KeyEvent.KEYCODE_NUMPAD_0).toString()
        in android.view.KeyEvent.KEYCODE_F1..android.view.KeyEvent.KEYCODE_F12 -> "F" + (k - android.view.KeyEvent.KEYCODE_F1 + 1)
        android.view.KeyEvent.KEYCODE_ESCAPE -> "Escape"
        android.view.KeyEvent.KEYCODE_DEL -> "Backspace"
        android.view.KeyEvent.KEYCODE_ENTER, android.view.KeyEvent.KEYCODE_NUMPAD_ENTER -> "Enter"
        android.view.KeyEvent.KEYCODE_TAB -> "Tab"
        android.view.KeyEvent.KEYCODE_SPACE -> "Space"
        android.view.KeyEvent.KEYCODE_INSERT -> "Insert"
        android.view.KeyEvent.KEYCODE_FORWARD_DEL -> "Delete"
        android.view.KeyEvent.KEYCODE_MOVE_HOME -> "Home"
        android.view.KeyEvent.KEYCODE_MOVE_END -> "End"
        android.view.KeyEvent.KEYCODE_PAGE_UP -> "PageUp"
        android.view.KeyEvent.KEYCODE_PAGE_DOWN -> "PageDown"
        android.view.KeyEvent.KEYCODE_DPAD_LEFT -> "Left"
        android.view.KeyEvent.KEYCODE_DPAD_RIGHT -> "Right"
        android.view.KeyEvent.KEYCODE_DPAD_UP -> "Up"
        android.view.KeyEvent.KEYCODE_DPAD_DOWN -> "Down"
        android.view.KeyEvent.KEYCODE_EQUALS -> if (e.isShiftPressed) "Plus" else "Equals"
        android.view.KeyEvent.KEYCODE_PLUS, android.view.KeyEvent.KEYCODE_NUMPAD_ADD -> "Plus"
        android.view.KeyEvent.KEYCODE_MINUS, android.view.KeyEvent.KEYCODE_NUMPAD_SUBTRACT -> "Minus"
        android.view.KeyEvent.KEYCODE_COMMA -> "Comma"
        android.view.KeyEvent.KEYCODE_PERIOD, android.view.KeyEvent.KEYCODE_NUMPAD_DOT -> "Period"
        android.view.KeyEvent.KEYCODE_SLASH, android.view.KeyEvent.KEYCODE_NUMPAD_DIVIDE -> "Slash"
        android.view.KeyEvent.KEYCODE_BACKSLASH -> "Backslash"
        android.view.KeyEvent.KEYCODE_SEMICOLON -> if (e.isShiftPressed) "Colon" else "Semicolon"
        android.view.KeyEvent.KEYCODE_APOSTROPHE -> "Quote"
        android.view.KeyEvent.KEYCODE_GRAVE -> "Backtick"
        android.view.KeyEvent.KEYCODE_LEFT_BRACKET -> "OpenBracket"
        android.view.KeyEvent.KEYCODE_RIGHT_BRACKET -> "CloseBracket"
        else -> null
    }
}

/** A theme name and the palette strip used by the desktop appearance page. */
@Composable
private fun ThemeSwatches(cards: List<JsonObject>, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val swatch = metrics.dp("settings", "themeSwatch", 16f)
    val radius = metrics.dp("settings", "themeSwatchRadius", 2f)
    for (card in cards) {
        val name = card["name"].str
        val selected = card["selected"].flag()
        Row(Modifier.fillMaxWidth().heightIn(min = metrics.twoLine)
            .clickable { send("settings.action", mapOf("id" to "appearance.selectTheme", "values" to mapOf("name" to name))) }
            .semantics { this.selected = selected },
            horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.width(metrics.icon)) { if (selected) DesignIcon("check", c.text) }
            Column(Modifier.weight(1f)) {
                T(name, type.ui)
                val status = card["error"].text ?: card["status"].text?.takeIf(String::isNotBlank)
                status?.let { T(it, type.small, c.muted) }
            }
            card["palette"].obj?.let { palette ->
                val colors = remember(palette, c.dark) { HirdColors.of("custom", palette, c.dark) }
                Row(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                    for (color in listOf(colors.canvas, colors.panel, colors.text, colors.accent)) {
                        Box(Modifier.size(swatch).clip(RoundedCornerShape(radius)).background(color))
                    }
                }
            }
        }
        card["exportAction"].obj?.let { action ->
            SettingsAction(action, null, send, primary = false)
        }
    }
}

/**
 * Settings → Voice call language: this phone's own choice (core/VoiceLanguage.kt), never the
 * hub's. Calls and dictation speak it; "Same as this device" follows the phone's language.
 */
@Composable
private fun VoiceLanguageRow(descriptor: JsonElement?) {
    val metrics = LocalMetrics.current
    val context = androidx.compose.ui.platform.LocalContext.current
    val device = java.util.Locale.getDefault()
    var chosen by remember { mutableStateOf(dev.hird.android.core.VoiceLanguage.choice(context)) }
    var open by rememberSaveable { mutableStateOf(false) }
    val label = descriptor["label"].text ?: "Voice call language"
    val supplied = descriptor["options"].objects.map { it["id"].str to it["label"].str }
    val choices = supplied.ifEmpty { dev.hird.android.core.VoiceLanguage.choices }
    val deviceTag = dev.hird.android.core.VoiceLanguage.bcp47(device)
    val deviceLanguage = choices.firstOrNull { it.first == deviceTag }?.second
        ?: deviceTag?.let { device.getDisplayName(device).ifEmpty { it } }
    val same = descriptor["deviceDefault"].text ?: dev.hird.android.core.VoiceLanguage.SAME_AS_DEVICE
    val deviceDefault = if (deviceLanguage == null) same else "$same ($deviceLanguage)"
    val options = listOf("" to deviceDefault) + choices
    val value = options.firstOrNull { it.first == chosen }?.second ?: chosen
    SelectorRow(label, value,
        Modifier.padding(horizontal = metrics.dp("settings", "navContentEdge", 20f))) { open = true }
    if (open) {
        ActionSheet(label, options.map { (tag, name) ->
            ActionItem(tag, name, true, null, false, tag == chosen, emptyList(), false)
        }, { open = false }) { option ->
            dev.hird.android.core.VoiceLanguage.choose(context, option.id)
            chosen = option.id
        }
    }
}

/**
 * Settings → Mark where I left off: this phone's own toggle (core/LeftOff.kt, on by default).
 * With it on, a thread opens where you stopped reading, below "New since you left".
 */
@Composable
private fun LeftOffRow() {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val context = androidx.compose.ui.platform.LocalContext.current
    var on by remember { mutableStateOf(dev.hird.android.core.LeftOff.enabled(context)) }
    Row(Modifier.fillMaxWidth().toggleable(value = on, role = Role.Switch) {
        on = it
        dev.hird.android.core.LeftOff.setEnabled(context, on)
    }.heightIn(min = metrics.twoLine).padding(horizontal = metrics.dp("settings", "navContentEdge", 20f), vertical = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            T("Mark where I left off", type.ui)
            T("Open a thread where you stopped reading, with a line above what is new", type.small, c.muted)
        }
        Spacer(Modifier.width(metrics.m))
        Switch(on, true)
    }
}

@Composable
private fun KeepScreenOnRow(on: Boolean, onChange: (Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Row(
        Modifier.fillMaxWidth().toggleable(value = on, role = Role.Switch, onValueChange = onChange)
            .heightIn(min = metrics.twoLine).padding(horizontal = metrics.dp("settings", "navContentEdge", 20f), vertical = metrics.xs),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            T("Keep the screen on while HIRD is open", type.ui)
            T("The phone won't lock or dim while HIRD is on screen. Uses more battery.", type.small, c.muted)
        }
        Spacer(Modifier.width(metrics.m))
        Switch(on, true)
    }
}
