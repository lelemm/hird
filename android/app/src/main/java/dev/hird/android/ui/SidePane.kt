package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import dev.hird.android.core.BrowserPlacement
import dev.hird.android.core.FrameJson
import dev.hird.android.core.flag
import dev.hird.android.core.double
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import dev.hird.android.ui.pane.BrowserPane
import dev.hird.android.ui.pane.ComposerCaret
import dev.hird.android.ui.pane.FilePane
import dev.hird.android.ui.pane.PaneGlyph
import dev.hird.android.ui.pane.PaneIcon
import dev.hird.android.ui.pane.Rename
import dev.hird.android.ui.pane.Shortcut
import dev.hird.android.ui.pane.TabInfo
import dev.hird.android.ui.pane.TabMark
import dev.hird.android.ui.pane.Tabs
import dev.hird.android.ui.pane.TermPaste
import dev.hird.android.ui.pane.TermScreen
import dev.hird.android.ui.pane.TerminalPane
import dev.hird.android.ui.pane.TerminalWire
import dev.hird.android.ui.pane.glyphOf
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Document chunks and terminal frames received outside the views.
 * File documents arrive in chunks (`filesDocument`), terminal frames
 * (`terminalFrame`, acknowledged one by one), the change the controller moved to
 * (`filesChange`), a multi-line paste to confirm (`terminalPasteConfirm`), a request to read the
 * clipboard for the shell's paste key (`terminalReadPaste`) and quiet notices (`terminalNotice`).
 */
@Stable
class SidePaneState(private val send: (String, Any?) -> Unit) {
    private val chunks = HashMap<Long, StringBuilder>()
    /**
     * At compact width the pane replaces the chat, so the phone remembers when Chat was chosen:
     * the controller's `chat` flag only applies in full-screen mode (the desktop shows both).
     * Cleared when another tab becomes active.
     */
    var chatChosen by mutableStateOf(false)
    var chatChosenFor by mutableStateOf<Long?>(null)
    var chatChosenForPlan by mutableStateOf<Int?>(null)
    /** Assembled documents by id: `{file?, old?, new?, rows?, sideBySide}`. */
    val documents = mutableStateMapOf<Long, JsonObject>()
    /** Side-pane terminals by tab id (the panel under the composer is not shown on a phone). */
    val terminals = mutableStateMapOf<Long, TermScreen>()
    /** The change the controller moved to: `filesChange` {id, row, ordinal}, with a serial so a repeat still scrolls. */
    var change by mutableStateOf<FilesChange?>(null)
    /** A multi-line paste waiting for the user's decision (`terminalPasteConfirm`). */
    var pasteConfirm by mutableStateOf<JsonObject?>(null)
    /** The shell's paste key was pressed (`terminalReadPaste` {tab, panel}): read the clipboard and paste. */
    var readPaste by mutableStateOf<Long?>(null)
    /** A quiet notice under the pane ("Copied by the terminal", a refused clipboard read). */
    var notice by mutableStateOf<String?>(null)
    /** Key bindings (`shortcuts` view), for the focused terminal (K04). */
    var shortcuts by mutableStateOf<List<Shortcut>>(emptyList())
    /** The open composer's key (`composer` view), whose saved caret Add to composer uses. */
    var composerKey: String? = null
    private var changes = 0

    /** The `caret` field of `files.add` / `terminal.add`. */
    fun caret(): Int? = ComposerCaret.caret(composerKey)

    data class FilesChange(val id: Long, val row: Int, val ordinal: Int?, val serial: Int)

    fun change(frame: JsonObject) {
        val id = (frame["id"] as? JsonPrimitive)?.content?.toLongOrNull() ?: return
        val row = frame["row"].int ?: return
        change = FilesChange(id, row, frame["ordinal"].int, ++changes)
    }

    fun document(frame: JsonObject) {
        val id = (frame["id"] as? JsonPrimitive)?.content?.toLongOrNull() ?: return
        if (frame["start"].flag()) chunks[id] = StringBuilder()
        val buffer = chunks[id] ?: return
        buffer.append(frame["chunk"].str)
        if (frame["end"].flag()) {
            chunks.remove(id)
            runCatching { FrameJson.parseToJsonElement(buffer.toString()) as? JsonObject }.getOrNull()?.let { documents[id] = it }
            // Keep a few recent documents only.
            if (documents.size > 6) documents.keys.sorted().take(documents.size - 6).forEach { documents.remove(it) }
        }
    }

    fun terminal(frame: JsonObject) {
        val f = TerminalWire.decode(frame) ?: return
        if (!f.panel) terminals[f.tab] = (terminals[f.tab] ?: TermScreen()).apply(f)
        // Acknowledge each frame: the controller paces its frames on these.
        send("terminal.ack", mapOf("tab" to f.tab, "panel" to f.panel, "frame" to f.serial))
    }

    /** `terminalReadPaste`: only the side pane's terminals are on screen here. */
    fun readPaste(frame: JsonObject) {
        if (frame["panel"].flag()) return
        readPaste = (frame["tab"] as? JsonPrimitive)?.content?.toLongOrNull()
    }

    fun shortcuts(view: JsonElement?) { shortcuts = Shortcut.list(view) }
}

private fun item(id: String, label: String, enabled: Boolean = true, detail: String? = null, children: List<ActionItem> = emptyList(), danger: Boolean = false) =
    ActionItem(id, label, enabled, detail, danger, null, children, false)

/**
 * The tab strip (B02, compact width, P375 "tabs at compact width"): the pinned Chat tab, then
 * the side tabs (icon, ellipsized title, marks, × on the selected one) scrolling, an overflow
 * list, full screen, and ⊕.
 */
@Composable
fun SideTabs(browser: JsonElement?, threadId: String, send: (String, Any?) -> Unit, adding: Boolean, side: SidePaneState? = null, modifier: Modifier = Modifier, setAdding: (Boolean) -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val tabs = browser["tabs"].objects
    val showChat = showsChat(browser, side)
    var menu by remember { mutableStateOf<TabInfo?>(null) }
    var renaming by remember { mutableStateOf<TabInfo?>(null) }
    var overflow by remember { mutableStateOf(false) }
    val infos = tabs.map { Tabs.info(it) }
    if (tabs.isNotEmpty()) Row(modifier.fillMaxWidth().padding(start = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
        // Chat stays pinned at the start, outside the scrolling tabs, with the thread's mark.
        SideTab(Tabs.info(JsonObject(mapOf("kind" to JsonPrimitive("chat")))).copy(title = "Chat", icon = dev.hird.android.ui.pane.TabIcon.Chat), showChat,
            dot = if (browser["chatMarked"].flag()) c.accent else null,
            iconLogo = browser["chatLogo"].text, iconColor = browser["chatLogoColor"].text) { side?.chooseChat(browser); send("browser.chat", mapOf("thread" to threadId)) }
        Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
            for (info in infos) {
                val selected = !showChat && browser["active"].scalarLong() == info.id
                SideTab(info, selected, onClose = { send("browser.close", mapOf("thread" to threadId, "tab" to info.id)) }.takeIf { selected },
                    onHold = { menu = info }) { side?.chatChosen = false; send("browser.select", mapOf("thread" to threadId, "tab" to info.id)) }
            }
        }
        if (tabs.size > 2) Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable(onClickLabel = "All tabs") { overflow = true }
            .semantics { contentDescription = "All tabs (${tabs.size + 1})" }, contentAlignment = Alignment.Center) { PaneIcon(PaneGlyph.More, c.text, size = metrics.actionIcon) }
        if (!showChat) {
            val full = browser["fullScreen"].flag()
            Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable { send("browser.fullScreen", mapOf("thread" to threadId, "fullScreen" to !full)) }
                .semantics { contentDescription = if (full) "Restore" else "Full screen" }, contentAlignment = Alignment.Center) {
                PaneIcon(if (full) PaneGlyph.Restore else PaneGlyph.Expand, c.text, size = metrics.actionIcon)
            }
        }
        Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable { setAdding(true) }.semantics { contentDescription = "Open beside the chat" },
            contentAlignment = Alignment.Center) { DesignIcon("add", c.text, size = metrics.actionIcon) }
    }
    if (adding) {
        val shared = browser["addMenu"].objects
        val targets = shared.filter { it["choice"].str.startsWith("targetBrowser") }
        val shellItems = shared.filter { it["choice"].str == "terminal" && it["shell"].text != null }
        val shellPaths = browser["shells"].objects.associate { it["path"].str to it["path"].text }
        val shells = shellItems.map { row ->
            val path = row["shell"].str
            item(row["id"].str, row["label"].str, row["disabled"].text == null, row["disabled"].text ?: shellPaths[path])
        }
        val host = browser["host"]
        val placement = BrowserPlacement(host["device"].text, host["here"].flag(), host["phoneAvailable"].flag(), host["pcAvailable"].flag())
        val switch = placement.switchTo
        val items = listOf(
            item("files", "Files", browser["filesReason"].text == null, browser["filesReason"].text),
            item("terminal", "Terminal", browser["terminalReason"].text == null, browser["terminalReason"].text),
            item("browser", "Browser", browser["reason"].text == null, browser["reason"].text ?: placement.label.takeIf { placement.device != null }),
        ) + listOfNotNull(
            switch?.let { item("host:$it", if (it == "pc") "Use PC for browser" else "Use this phone for browser") },
            shared.firstOrNull { it["id"].str == "target-browser" }?.let { header ->
                item("", header["label"].str, children = targets.map { row ->
                    item(row["id"].str, row["label"].str, row["disabled"].text == null, row["disabled"].text)
                })
            },
            shared.firstOrNull { it["id"].str == "shells" && shells.isNotEmpty() }?.let { item("", it["label"].str, children = shells) },
        )
        ActionSheet("Open beside the chat", items, { setAdding(false) }) { a ->
            when {
                a.id == "files" -> send("files.new", mapOf("thread" to threadId))
                a.id == "terminal" -> send("terminal.new", mapOf("thread" to threadId))
                shellItems.any { it["id"].str == a.id } -> {
                    val shell = shellItems.first { it["id"].str == a.id }["shell"].str
                    send("terminal.new", mapOf("thread" to threadId, "shell" to shell))
                }
                targets.any { it["id"].str == a.id } -> {
                    side?.chatChosen = false
                    val row = targets.first { it["id"].str == a.id }
                    send("browser." + row["choice"].str, mapOf("thread" to threadId, "pairing" to row["pairing"].text))
                }
                a.id == "browser" -> send("browser.new", mapOf("thread" to threadId))
                a.id.startsWith("host:") -> send("browser.hostSelect", mapOf("thread" to threadId, "device" to a.id.removePrefix("host:")))
            }
        }
    }
    if (overflow) {
        val items = listOf(item("chat", "Chat", detail = if (showChat) "Shown" else null)) + infos.map { i ->
            item("tab:${i.id}", i.title, detail = listOfNotNull(i.detail, Tabs.describe(i, !showChat && browser["active"].scalarLong() == i.id).substringAfter(", ${i.title}").removePrefix(", ").takeIf { it.isNotEmpty() }).joinToString(" · ").ifEmpty { null })
        }
        ActionSheet("Tabs", items, { overflow = false }) { a ->
            if (a.id == "chat") { side?.chooseChat(browser); send("browser.chat", mapOf("thread" to threadId)) }
            else { side?.chatChosen = false; send("browser.select", mapOf("thread" to threadId, "tab" to a.id.removePrefix("tab:").toLongOrNull())) }
        }
    }
    menu?.let { t ->
        val terminal = t.kind == "terminal"
        val items = listOfNotNull(
            item("rename", "Rename").takeIf { terminal },
            item("clearName", "Use the shell's title").takeIf { terminal },
            item("restart", "Restart").takeIf { terminal && Tabs.canRestart(t) },
            item("close", "Close tab", danger = false),
        )
        ActionSheet(listOfNotNull(t.title, t.detail).joinToString(" · "), items, { menu = null }) { a ->
            when (a.id) {
                "rename" -> renaming = t
                "clearName" -> send("terminal.rename", mapOf("thread" to threadId, "tab" to t.id, "panel" to false, "data" to mapOf("name" to "")))
                "restart" -> send("terminal.restart", mapOf("thread" to threadId, "tab" to t.id, "panel" to false, "data" to emptyMap<String, Any?>()))
                "close" -> send("browser.close", mapOf("thread" to threadId, "tab" to t.id))
            }
        }
    }
    renaming?.let { t -> RenameDialog(t.title, { renaming = null }) { data -> send("terminal.rename", mapOf("thread" to threadId, "tab" to t.id, "panel" to false, "data" to data)) } }
}

/** Rename a terminal (E02, P343): the title selected; Save keeps it, Cancel or Back discards, Clear restores the shell's title. */
@Composable
private fun RenameDialog(original: String, onDone: () -> Unit, onSave: (Map<String, Any?>) -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val type = LocalType.current
    var value by remember { mutableStateOf(TextFieldValue(original, TextRange(0, original.length))) }
    val focus = remember { FocusRequester() }
    fun save() { Rename.data(original, value.text)?.let(onSave); onDone() }
    androidx.compose.ui.window.Dialog(onDismissRequest = onDone) {
        Column(Modifier.clip(RoundedCornerShape(metrics.modalRadius)).background(c.raised).padding(metrics.panelInset)) {
            T("Rename terminal", type.title)
            BasicTextField(value, { value = it }, singleLine = true, textStyle = type.ui.copy(color = c.text), cursorBrush = SolidColor(c.text),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done), keyboardActions = KeyboardActions(onDone = { save() }),
                modifier = Modifier.padding(top = metrics.m).fillMaxWidth().heightIn(min = metrics.control)
                    .clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(horizontal = metrics.m, vertical = metrics.s).focusRequester(focus)
                    .onPreviewKeyEvent { e ->
                        if (e.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                        when (e.key) { Key.Enter -> { save(); true }; Key.Escape -> { onDone(); true }; else -> false }
                    })
            T("An empty name goes back to the shell's title.", type.small, c.muted, modifier = Modifier.padding(top = metrics.xs))
            Row(Modifier.fillMaxWidth().padding(top = metrics.m), horizontalArrangement = Arrangement.End) {
                TextAction("Clear") { value = TextFieldValue("") }
                TextAction("Cancel") { onDone() }
                PrimaryButton("Save") { save() }
            }
        }
    }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
}

/** The expanded side pane uses the same per-thread ratio as desktop. */
@Composable
fun SideSplit(browser: JsonElement?, thread: String, side: SidePaneState, send: (String, Any?) -> Unit, modifier: Modifier, chat: @Composable () -> Unit) {
    val colors = LocalHird.current
    BoxWithConstraints(modifier) {
        val width = with(LocalDensity.current) { maxWidth.toPx() }
        val ratio = (browser["ratio"].double?.toFloat() ?: 0.5f).coerceIn(0.30f, 0.70f)
        var dragging by remember(thread) { mutableStateOf<Float?>(null) }
        val current = dragging ?: ratio
        Row(Modifier.fillMaxSize()) {
            Box(Modifier.weight(current).fillMaxHeight()) { chat() }
            Box(Modifier.width(12.dp).fillMaxHeight()
                .draggable(rememberDraggableState { dx ->
                    if (width > 0) dragging = ((dragging ?: ratio) + dx / width).coerceIn(0.30f, 0.70f)
                }, Orientation.Horizontal, onDragStopped = {
                    dragging?.let { send("browser.ratio", mapOf("thread" to thread, "ratio" to it)) }
                    dragging = null
                }).semantics { contentDescription = "Resize side pane" }, contentAlignment = Alignment.Center) {
                Box(Modifier.width(1.dp).fillMaxHeight().background(colors.rule))
            }
            SideContent(browser, thread, side, send, Modifier.weight(1f - current))
        }
    }
}

private fun JsonElement?.isNullishPrimitive() = this == null || this is kotlinx.serialization.json.JsonNull
internal fun JsonElement?.scalarLong() = (this as? JsonPrimitive)?.content?.toLongOrNull()

@Composable
private fun SideTab(
    info: TabInfo, selected: Boolean, dot: Color? = null, iconLogo: String? = null, iconColor: String? = null,
    onClose: (() -> Unit)? = null, onHold: (() -> Unit)? = null, onClick: () -> Unit,
) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val tint = if (selected) c.text else c.muted
    val min = metrics.dp("pane", "tabMin", 110f)
    val max = metrics.dp("pane", "tabMax", 200f)
    Row(Modifier.padding(end = metrics.xs).widthIn(min = min, max = max).heightIn(min = metrics.touch)
        .clip(RoundedCornerShape(metrics.controlRadius)).background(if (selected) c.canvas else c.panel)
        .tapAndHold(onClick, onHold).semantics { contentDescription = Tabs.describe(info, selected) }
        .padding(start = metrics.s, end = if (onClose != null) metrics.zero else metrics.s),
        horizontalArrangement = Arrangement.spacedBy(metrics.xs), verticalAlignment = Alignment.CenterVertically) {
        when (info.mark) {
            TabMark.Loading -> Icon(YIcon.Spinner, c.muted, size = metrics.icon)
            TabMark.Bell -> PaneIcon(PaneGlyph.Bell, c.warning, size = metrics.icon)
            else -> if (iconLogo != null) Logo(iconLogo, tabLogoColor(iconColor, tint), size = metrics.icon)
                else PaneIcon(glyphOf(info.icon), if (info.mark == TabMark.Failed) c.failure else tint, size = metrics.icon)
        }
        T(info.title, type.ui, tint, maxLines = 1,
            weight = if (selected) FontWeight.Bold else FontWeight.Normal,
            modifier = Modifier.weight(1f, fill = false))
        info.agentLogo?.let { Logo(it, tabLogoColor(info.agentColor, c.accent), size = metrics.icon) }
        info.git?.let { T(it, type.monoSmall, gitColor(it, c)) }
        if (info.mark == TabMark.Exited) T("exit ${info.exitCode}", type.monoSmall, if (info.exitCode == 0) c.muted else c.failure)
        val mark = dot ?: if (info.mark == TabMark.Unseen) c.unread else null
        mark?.let { Box(Modifier.size(metrics.unreadDot).clip(CircleShape).background(it)) }
        if (onClose != null) Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
            .clickable(onClick = onClose).semantics { contentDescription = "Close ${info.title}" },
            contentAlignment = Alignment.Center) { PaneIcon(PaneGlyph.Close, c.muted, size = metrics.actionIcon) }
    }
}

private fun tabLogoColor(color: String?, fallback: Color): Color =
    color?.let { runCatching { Color(android.graphics.Color.parseColor(it)) }.getOrNull() } ?: fallback

fun gitColor(mark: String, c: HirdColors): Color = when (mark.firstOrNull()) {
    'A', 'U', '?' -> c.gitAdded
    'M', 'R' -> c.gitModified
    'D', '!' -> c.gitDeleted
    else -> c.muted
}

/** The active side tab's content (compact width replaces the chat with it), with the pane's notice. */
@Composable
fun SideContent(browser: JsonElement?, threadId: String, side: SidePaneState, send: (String, Any?) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val active = browser["active"].scalarLong()
    val tab = browser["tabs"].objects.firstOrNull { it["id"].scalarLong() == active }
    Box(modifier.fillMaxSize().background(c.canvas)) {
        when (tab?.get("kind").str) {
            // (the terminal pads its key row; the lists scroll under the navigation bar)
            "files" -> FilesTree(browser["files"].obj(), threadId, active, send)
            "file", "diff" -> FilePane(browser["files"].obj(), tab!!, threadId, active, side, send)
            "terminal" -> TerminalPane(threadId, tab!!, side.terminals[active ?: -1], side, send)
            "btw" -> BtwPane(browser["btw"], send)
            "plan" -> PlanningPane(browser["plan"], send)
            "markdown" -> ArtifactMarkdownPane(browser["markdown"])
            "browser", "targetBrowser" -> if (tab != null && active != null) BrowserPane(browser, tab, threadId, active, send)
            else -> {}
        }
        side.notice?.let { n ->
            LaunchedEffect(n) { kotlinx.coroutines.delay(3000); if (side.notice == n) side.notice = null }
            T(n, LocalType.current.small, c.text, modifier = Modifier.align(Alignment.TopCenter).padding(top = metrics.s)
                .clip(RoundedCornerShape(metrics.controlRadius)).background(c.raised).padding(horizontal = metrics.m, vertical = metrics.xs))
        }
    }
}

/** Files (A23): the worktree tree with git marks; folders expand, files open, changed files diff. */
@Composable
private fun FilesTree(view: JsonObject?, threadId: String, tab: Long?, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val folders = view?.get("folders").obj()
    var menu by remember { mutableStateOf<Pair<String, JsonObject>?>(null) }
    fun cmd(name: String, data: Map<String, Any?>) = send("files.$name", mapOf("thread" to threadId, "tab" to tab, "data" to data))
    // Parent paths are the keys in the shared tree projection.
    val rows = remember(folders) {
        buildList {
            fun walk(path: String, depth: Int) {
                for (entry in folders?.get(path).objects) {
                    val full = entry["path"].text ?: if (path.isEmpty()) entry["name"].str else "$path/${entry["name"].str}"
                    add(Triple(full, depth, entry))
                    if (entry["directory"].flag() && entry["expanded"].flag()) walk(full, depth + 1)
                }
            }
            walk("", 0)
        }
    }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = metrics.s),
            verticalAlignment = Alignment.CenterVertically) {
            val tools = view?.get("tools")
            TextAction(tools["pane.files.refresh"]["label"].text?.removeSuffix(" (F5)") ?: "Refresh", style = type.small) { cmd("refresh", emptyMap()) }
            TextAction(tools["pane.files.collapse.all"]["label"].text ?: "Collapse all", view?.get("canCollapse").flag(), style = type.small) { cmd("collapse", emptyMap()) }
            val shown = view?.get("showIgnored").flag()
            TextAction(tools["pane.files.ignored"]["label"].text ?: if (shown) "Hide ignored" else "Show ignored",
                style = type.small) { cmd("ignored", mapOf("show" to !shown)) }
        }
        view?.get("status").text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs)) }
        LazyColumn(Modifier.fillMaxSize(), contentPadding = androidx.compose.foundation.layout.PaddingValues(bottom = metrics.xl)) {
            view?.get("errors").obj()?.forEach { (path, message) ->
                if (path.isNotEmpty()) message.text?.let { error ->
                    item("error:$path") { T("$path · $error", type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.panelInset)) }
                }
            }
            items(rows, key = { it.first }) { (path, depth, entry) ->
                val dir = entry["directory"].flag()
                val expanded = entry["expanded"].flag()
                val expandable = entry["expandable"].flag(dir)
                val press = when {
                    !dir -> Modifier.tapAndHold({ cmd("open", mapOf("path" to path)) }, { menu = path to entry })
                    expandable -> Modifier.clickable(onClickLabel = if (expanded) "Collapse" else "Expand") {
                        cmd("expand", mapOf("path" to path, "expanded" to !expanded))
                    }
                    else -> Modifier
                }
                val indent = metrics.dp("row", "indent", 16f) * depth
                Row(Modifier.fillMaxWidth().heightIn(min = maxOf(metrics.touch, metrics.oneLine)).then(press)
                    .padding(start = metrics.m + indent, end = metrics.m),
                    horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                    val icon = when { !dir -> "file"; expanded -> "folder-open"; else -> "folder" }
                    val ink = if (entry["ignored"].flag()) c.muted else c.text
                    DesignIcon(icon, if (expanded) ink else c.muted)
                    T(entry["name"].str, type.ui, ink, modifier = Modifier.weight(1f))
                    entry["mark"].text?.let { mark ->
                        T(mark, type.small, gitColor(mark, c),
                            modifier = Modifier.semantics { entry["markTooltip"].text?.let { contentDescription = it } })
                    }
                    if (dir && entry["changed"].flag()) DesignIcon("diff", c.gitModified,
                        modifier = Modifier.semantics { contentDescription = "Contains changed files" })
                }
            }
        }
    }
    menu?.let { (path, e) ->
        val items = listOf(ActionItem("open", "Open", true, null, false, null, emptyList(), false)) +
            listOfNotNull(e["mark"].text?.let { ActionItem("diff", "Show changes", true, it, false, null, emptyList(), false) }) +
            listOf(ActionItem("duplicate", "Open in a new tab", true, null, false, null, emptyList(), false))
        ActionSheet(path, items, { menu = null }) { a ->
            when (a.id) {
                "open" -> cmd("open", mapOf("path" to path))
                "diff" -> cmd("diff", mapOf("path" to path))
                "duplicate" -> cmd("open", mapOf("path" to path, "duplicate" to true))
            }
        }
    }
}

/** Whether the chat is shown (no side tab active, or the chat chosen). */
fun showsChat(browser: JsonElement?, side: SidePaneState? = null): Boolean =
    browser["active"].isNullishPrimitive() || browser["chat"].flag() || browser["tabs"].objects.isEmpty() ||
        (side != null && side.chatChosen && side.chatChosenFor == browser["active"].scalarLong() &&
            side.chatChosenForPlan == browser["plan"]["revision"].int)

/** Chat chosen while [browser]'s active tab is open: shown until another tab becomes active. */
fun SidePaneState.chooseChat(browser: JsonElement?) {
    chatChosen = true
    chatChosenFor = browser["active"].scalarLong()
    chatChosenForPlan = browser["plan"]["revision"].int
}

/** A multi-line paste into a terminal waits for a decision (`terminal.pasteDecision`, E07). */
@Composable
fun PasteConfirm(p: JsonObject, send: (String, Any?) -> Unit, onDone: () -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    var remember by remember { mutableStateOf(false) }
    fun decide(allow: Boolean) {
        send("terminal.pasteDecision", mapOf("thread" to p["thread"].str, "tab" to p["tab"].scalarLong(), "panel" to p["panel"].flag(),
            "data" to mapOf("token" to p["token"].scalarLong(), "allow" to allow, "remember" to (allow && remember))))
        onDone()
    }
    androidx.compose.ui.window.Dialog(onDismissRequest = { decide(false) }) {
        Column(Modifier.clip(RoundedCornerShape(metrics.modalRadius)).background(c.raised).padding(metrics.panelInset)) {
            T(TermPaste.question(p["lines"].int ?: 2), LocalType.current.title)
            T("The shell did not ask for bracketed paste, so each line runs as a command.", LocalType.current.ui, c.muted, modifier = Modifier.padding(top = metrics.xs))
            Row(Modifier.padding(top = 10.dp).clickable { remember = !remember }.semantics { contentDescription = "Don't ask again, " + if (remember) "on" else "off" },
                verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(18.dp).clip(RoundedCornerShape(4.dp)).background(if (remember) c.accent else c.input), contentAlignment = Alignment.Center) {
                    if (remember) Icon(YIcon.Check, c.onAccent, size = 14.dp)
                }
                Spacer(Modifier.width(8.dp)); T("Don't ask again", LocalType.current.ui)
            }
            Row(Modifier.fillMaxWidth().padding(top = metrics.m), horizontalArrangement = Arrangement.End) {
                TextAction("Cancel") { decide(false) }
                PrimaryButton("Paste") { decide(true) }
            }
        }
    }
}
