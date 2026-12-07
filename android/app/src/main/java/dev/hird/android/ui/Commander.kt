package dev.hird.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import android.content.res.Configuration
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull

internal data class FocusedApproval(val threadId: String, val cardId: String)

internal class CommanderApprovalFocus {
    var approval: FocusedApproval? = null
        private set

    fun update(card: FocusedApproval, focused: Boolean) {
        if (focused) approval = card
        else if (approval == card) approval = null
    }
}

internal val LocalCommanderApprovalFocus = androidx.compose.runtime.staticCompositionLocalOf<CommanderApprovalFocus?> { null }

/**
 * The Commander (A22, `shell.commander`): a query field and the controller's rows. Key caps are
 * shown only with a hardware keyboard. `commander.query`, `.pick`, `.back`, `.close`.
 */
@Composable
fun CommanderSheet(view: JsonObject, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val step = view["step"].text
    val level = view["view"]
    val entries = level["entries"].objects
    val rows = remember(entries) {
        var section = ""
        val counts = mutableMapOf<String, Int>()
        entries.map { row ->
            if (row["kind"].str == "section") section = row["label"].str
            val name = row["id"].text ?: row["label"].str
            val anchor = "${section.length}:$section/${name.length}:$name/${row["kind"].str}"
            val occurrence = counts.getOrDefault(anchor, 0)
            counts[anchor] = occurrence + 1
            "$anchor:$occurrence" to row
        }
    }
    val checkSlot = level["leadingCheck"].flag()
    var query by remember(step) { mutableStateOf(TextFieldValue(view["query"].str, TextRange(view["query"].str.length))) }
    val focus = remember { FocusRequester() }
    val hardKeys = LocalConfiguration.current.keyboard == Configuration.KEYBOARD_QWERTY
    HirdSheet({ send("commander.close", null) }) {
        BackHandler(enabled = step != null && query.text.isEmpty()) { send("commander.back", null) }
        Column(Modifier.fillMaxWidth().imePadding().navigationBarsPadding().padding(bottom = metrics.s)) {
            level["chip"].text?.let { label ->
                Row(
                    Modifier.fillMaxWidth().heightIn(min = metrics.touch).clickable(onClickLabel = "Back") { send("commander.back", null) }
                        .padding(horizontal = metrics.panelInset),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    DesignIcon("back", c.text)
                    Spacer(Modifier.width(metrics.s))
                    T(label, type.ui)
                }
            }
            BasicTextField(query, { value ->
                val changed = value.text != query.text
                query = value
                if (changed) send("commander.query", mapOf("text" to value.text))
            }, singleLine = true, textStyle = type.ui.copy(color = c.text), cursorBrush = SolidColor(c.text),
                modifier = Modifier.fillMaxWidth().heightIn(min = metrics.touch).focusRequester(focus),
                decorationBox = { input ->
                    Box(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset), contentAlignment = Alignment.CenterStart) {
                        if (query.text.isEmpty()) T(level["placeholder"].str, type.ui, c.muted)
                        input()
                    }
                })
            LaunchedEffect(step) { runCatching { focus.requestFocus() } }
            Box(Modifier.fillMaxWidth().height(metrics.dp("line", "hairline", 1f)).background(c.rule))
            androidx.compose.runtime.key(step) {
                LazyColumn(Modifier.fillMaxWidth().weight(1f, fill = false)) {
                    if (rows.isEmpty()) item {
                        T(level["empty"].str, type.ui, c.muted, modifier = Modifier.padding(metrics.panelInset))
                    }
                    // The same command may appear in Recent and again under its ordinary heading.
                    items(rows, key = { it.first }) { (_, row) ->
                        if (row["kind"].str == "section") {
                            T(row["label"].str, type.small, c.muted, modifier = Modifier
                                .padding(horizontal = metrics.panelInset, vertical = metrics.xs).semantics { heading() })
                        } else {
                            val reason = row["reason"].text
                            val detail = row["detail"].text ?: reason
                            val enabled = reason == null
                            val checked = (row["checked"] as? kotlinx.serialization.json.JsonPrimitive)?.booleanOrNull
                            Row(Modifier.fillMaxWidth().heightIn(min = maxOf(metrics.touch, metrics.twoLine))
                                .clickable(enabled = enabled) { send("commander.pick", mapOf("id" to row["id"].str, "query" to view["query"].str)) }
                                .semantics { checked?.let { selected = it } }
                                .padding(horizontal = metrics.panelInset, vertical = metrics.xs),
                                horizontalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(metrics.s),
                                verticalAlignment = Alignment.CenterVertically) {
                                if (checkSlot) Box(Modifier.width(metrics.icon)) {
                                    if (checked == true) DesignIcon("check", c.text)
                                }
                                Column(Modifier.weight(1f)) {
                                    T(row["label"].str, type.ui, if (enabled) c.text else c.unavailable)
                                    detail?.let { T(it, type.small, c.muted) }
                                }
                                if (step != null || hardKeys) row["trailing"].text?.let { T(it, type.small, c.muted) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** The header sheet (A06): the title and its Rename, the state and place, the links, Copy ID. */
@Composable
fun HeaderSheet(shell: JsonElement?, sidebar: JsonElement?, send: (String, Any?) -> Unit, onDismiss: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val clipboard = LocalClipboardManager.current
    val threadId = shell["threadId"].str
    val row = sidebar["sections"].objects.flatMap { it["rows"].objects }.firstOrNull { it["id"].str == threadId }
    val actions = ActionItem.list(row?.get("actions"))
    HirdSheet(onDismiss) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().verticalScroll(rememberScrollState()).padding(horizontal = metrics.panelInset).padding(bottom = metrics.l)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                T(shell["title"].str, type.title, modifier = Modifier.weight(1f))
                actions.firstOrNull { it.id == "rename" }?.let { a -> TextAction(a.label, a.enabled) { onDismiss(); send("sidebar.action", mapOf("action" to "rename", "ids" to listOf(threadId))) } }
            }
            shell["tag"].text?.let { T(it, type.ui, c.muted) }
            Spacer(Modifier.heightIn(min = metrics.s))
            shell["location"].text?.let { Field("Where", it) }
            row?.get("providerName").text?.let { Field("Harness", it) }
            row?.get("line2")?.get("branch").text?.let { Field("Branch", it) }
            val links = shell["links"].objects + shell["related"].objects
            if (links.isNotEmpty()) {
                T("Links", type.small, c.muted, modifier = Modifier.padding(top = metrics.s))
                for (l in links) {
                    val id = l["id"].text
                    T(l["label"].str, type.ui, if (id == null) c.muted else c.text,
                        modifier = Modifier.fillMaxWidth().clickable(enabled = id != null) { onDismiss(); send("sidebar.open", mapOf("id" to id)) }.heightIn(min = metrics.touch).padding(vertical = metrics.s))
                }
            }
            Spacer(Modifier.heightIn(min = metrics.s))
            Row(Modifier.fillMaxWidth().clickable { clipboard.setText(AnnotatedString(row?.get("copyId").text ?: threadId)); onDismiss() }.heightIn(min = metrics.touch).padding(vertical = metrics.s), verticalAlignment = Alignment.CenterVertically) {
                Icon(YIcon.Copy, c.text, size = metrics.actionIcon); Spacer(Modifier.width(metrics.s)); T("Copy thread ID", type.ui)
            }
        }
    }
}

@Composable
private fun Field(label: String, value: String) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    Row(Modifier.padding(vertical = metrics.xs)) {
        T(label, LocalType.current.ui, c.muted, modifier = Modifier.weight(1f, fill = false))
        Spacer(Modifier.width(metrics.s))
        T(value, LocalType.current.ui, modifier = Modifier.weight(3f))
    }
}

@Suppress("unused") private fun JsonElement?.n() = int

/** Where a share goes (C09): a thread from the list, or a new thread. */
@Composable
fun ShareTargetSheet(sidebar: JsonElement?, share: dev.hird.android.core.Share, onDismiss: () -> Unit, onPick: (String?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val rows = sidebar["sections"].objects.flatMap { s -> s["rows"].objects.map { it to (s["header"]["machine"].text ?: "") } }.distinctBy { it.first["id"].str }
    HirdSheet(onDismiss) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = metrics.m)) {
            T("Share to a thread", type.title, modifier = Modifier.padding(horizontal = metrics.panelInset))
            T(listOfNotNull(share.paths.size.takeIf { it > 0 }?.let { "$it ${if (it == 1) "file" else "files"}" }, share.text?.takeIf { it.isNotBlank() }?.let { "text" }).joinToString(" and "),
                type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs))
            Row(Modifier.fillMaxWidth().clickable { onPick(null) }.heightIn(min = metrics.touch).padding(horizontal = metrics.panelInset), verticalAlignment = Alignment.CenterVertically) {
                Icon(YIcon.Plus, c.text, size = metrics.actionIcon); Spacer(Modifier.width(metrics.s)); T("New thread", type.ui)
            }
            LazyColumn(Modifier.fillMaxWidth().weight(1f, fill = false)) {
                items(rows, key = { it.first["id"].str }) { (r, machine) ->
                    Row(Modifier.fillMaxWidth().clickable { onPick(r["id"].str) }.heightIn(min = metrics.touch).padding(horizontal = metrics.panelInset), verticalAlignment = Alignment.CenterVertically) {
                        T(r["title"].str, type.ui, maxLines = 1, modifier = Modifier.weight(1f))
                        T(machine, type.small, c.muted)
                    }
                }
            }
        }
    }
}
