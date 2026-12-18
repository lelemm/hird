package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import dev.hird.android.core.list
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.long
import dev.hird.android.core.double
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/**
 * The composer (`ComposerView`): notices, running commands, the queue, the field, the button row
 * and the control row. Commands carry the composer's `key`.
 */
@Composable
fun Composer(view: JsonElement?, send: (String, Any?) -> Unit, history: JsonElement? = null, logo: Pair<String, Color?>? = null, short: Boolean = false) {
    val composer = view as? JsonObject ?: return
    CompositionLocalProvider(LocalType provides LocalComposerType.current, LocalComposerChrome provides true) {
        ComposerContent(composer, send, history, logo, short)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ComposerContent(composer: JsonObject, send: (String, Any?) -> Unit, history: JsonElement?, logo: Pair<String, Color?>?, short: Boolean) {
    val c = LocalHird.current
    val type = LocalType.current
    val key = composer["key"].str
    val act: (ActionItem) -> Unit = { a -> if (a.enabled) send("composer.action", mapOf("key" to key, "id" to a.id)) }
    // A phone held sideways with the keyboard open (P626): one line of text, the controls behind one button.
    val folded = foldsComposer(short, androidx.compose.foundation.layout.WindowInsets.isImeVisible, dictating(composer))
    var controlsOpen by remember(key) { mutableStateOf(false) }

    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
        ComposerNotices(composer, send)
        TodoList(composer["todoList"].obj(), key, type)
        RunningCommands(composer["runningCommands"].obj(), type, act)
        Queue(composer, act)

        ComposerStatusNotice(composer, send)
        composer["ultrafastWarning"].text?.let { T(it, type.small, c["HirdUltrafast"], modifier = Modifier.padding(vertical = 4.dp)) }
        val attachments = composer["attachments"].objects
        if (attachments.isNotEmpty()) Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (row in attachments) AttachmentRow(row, act)
        }
        if (composer["showEditor"].flag(true)) {
            // A different conversation must not inherit the previous editor's focus.
            androidx.compose.runtime.key(key) { Editor(composer, key, send, history, onControls = if (folded) ({ controlsOpen = true }) else null) }
        }
        if (composer["btwCommand"].flag()) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                T("BTW · Read-only · Not saved", type.small, c.accent, modifier = Modifier.weight(1f))
                TextAction("Cancel") { send("btw.cancelCommand", null) }
            }
        }
        val plan = composer["planning"]
        plan["feedbackRevision"].int?.let { revision ->
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                T("Changes to plan · v$revision", type.small, c.accent, modifier = Modifier.weight(1f))
                TextAction("Cancel") { send("planning.cancelChanges", null) }
            }
        }
        if (!folded) ControlRow(composer, act, logo, send)
        // The sheet takes the keyboard's focus, so the row unfolds behind it; it stays open regardless.
        if (controlsOpen) {
            ActionSheet(null, foldedControls(composer), { controlsOpen = false }) { a ->
                if (a.id == FOLDED_PLAN) send("planning.toggle", null) else act(a)
            }
        }
    }
}

/** The id of Plan among the folded controls; it is not a composer action but `planning.toggle`. */
internal const val FOLDED_PLAN = "planning.toggle"

/** The control row's order: model, effort, speed, mode, agents, then the rest, Fork last. */
internal fun orderedControls(composer: JsonObject): List<JsonObject> {
    val rank = mapOf("model" to 0, "effort" to 1, "fast" to 2, "speed" to 2, "mode" to 3, "agents" to 4)
    return composer["controls"].objects.sortedBy { if (it["id"].str == "fork") 9 else rank[it["id"].str] ?: 5 }
}

/**
 * The control row as one sheet (P626): the same controls in the same order, each opening its own
 * choices, and Plan after effort when the thread offers it. Named in words, since the row's icons
 * are not shown.
 */
internal fun foldedControls(composer: JsonObject): List<ActionItem> {
    val plan = composer["planning"]
    val planItem = if (!plan["available"].flag()) null else ActionItem(FOLDED_PLAN,
        if (plan["enabled"].flag()) "Turn Plan off" else "Turn Plan on", plan["canToggle"].flag(),
        "Applies to the next turn".takeIf { plan["nextTurn"].flag() }, false, null, emptyList(), false)
    val controls = orderedControls(composer).mapNotNull { ctl -> ActionItem.of(ctl) }
    val planAfter = controls.indexOfFirst { it.id == "effort" }
    return buildList {
        if (planAfter < 0) planItem?.let(::add)
        controls.forEachIndexed { i, a ->
            val label = a.detail ?: a.label
            // The current choice beside the name, unless the name already says it ("effort: high").
            val choice = a.children.firstOrNull { it.checked == true }?.label?.takeUnless { label.contains(it, ignoreCase = true) }
            add(a.copy(label = label, detail = choice))
            if (i == planAfter) planItem?.let(::add)
        }
    }
}

/**
 * The new thread's empty state (P608): "Create a thread for ‹project› on ‹machine› in the
 * worktree ‹worktree›" (cross-machine-projects) with the three selectors inline (their menus as sheets), the machine and folder
 * under it. The worktree menu ends with New worktree… when the target can create one (P609).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun DraftSentence(composer: JsonObject, send: (String, Any?) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalHird.current
    val type = LocalType.current
    val key = composer["key"].str
    val sentence = composer["sentence"]
    val act: (ActionItem) -> Unit = { a -> if (a.enabled) send("composer.action", mapOf("key" to key, "id" to a.id)) }
    val project = ActionItem.of(composer["project"]) ?: return
    val machine = ActionItem.of(composer["machine"])
    val worktree = ActionItem.of(composer["worktree"])
    var open by remember { mutableStateOf<ActionItem?>(null) }
    val words = type.ui.copy(fontSize = 16.sp)
    @Composable
    fun selector(a: ActionItem) {
        Row(Modifier.clip(RoundedCornerShape(5.dp)).background(c.input).clickable(enabled = a.enabled) { if (a.children.isNotEmpty()) open = a else act(a) }
            .heightIn(min = 40.dp).padding(horizontal = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            T(a.label, words, maxLines = 1)
        }
    }
    Column(modifier.padding(horizontal = 16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally), verticalArrangement = Arrangement.spacedBy(6.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            T(sentence["lead"].str, words, c.muted)
            selector(project)
            if (machine != null) {
                T(sentence["on"].str, words, c.muted)
                selector(machine)
            }
            if (worktree != null) {
                T(sentence["join"].str, words, c.muted)
                selector(worktree)
            }
        }
        sentence["detail"].text?.let { T(it, type.small, c.muted, maxLines = 1, modifier = Modifier.padding(top = 8.dp)) }
    }
    open?.let { o -> ActionSheet(o.label, o.children, { open = null }) { act(it) } }
}

/**
 * The thread's open plan (`todoList`) as a card: the title, the count and a progress rule. Folded
 * (the default, to keep the transcript in view) it shows the step under way on one line; open, every
 * step. The heading toggles it, remembered per conversation.
 */
@Composable
private fun TodoList(list: JsonObject?, key: String, type: HirdType) {
    list ?: return
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    var open by remember(key) { mutableStateOf(false) }
    val steps = list["steps"].objects
    val done = list["done"].int ?: steps.count { it["state"].str == "done" }
    val total = (list["total"].int ?: steps.size).coerceAtLeast(1)
    val current = steps.firstOrNull { it["state"].str == "active" } ?: steps.firstOrNull { it["state"].str != "done" }
    Column(
        Modifier.fillMaxWidth().padding(vertical = metrics.xs)
            .clip(RoundedCornerShape(metrics.cardRadius)).background(c.raised)
            .border(metrics.hairline, c.rule, RoundedCornerShape(metrics.cardRadius)),
    ) {
        Column(
            Modifier.fillMaxWidth().clickable { open = !open }
                .semantics { contentDescription = list["title"].str + if (open) ", open" else ", folded" }
                .padding(horizontal = metrics.s + metrics.xs, vertical = metrics.s),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                T("Todo list", type.composerAction, weight = FontWeight.SemiBold)
                T("$done of $total done", type.small, c.muted, modifier = Modifier.padding(start = metrics.s).weight(1f), maxLines = 1)
            }
            Box(Modifier.fillMaxWidth().padding(top = metrics.xs).height(metrics.hair).clip(RoundedCornerShape(metrics.hair / 2)).background(c.input)) {
                Box(Modifier.fillMaxWidth(done.toFloat() / total).height(metrics.hair).background(c.accent))
            }
            if (!open) current?.let { TodoStep(it, type, maxLines = 1, modifier = Modifier.padding(top = metrics.xs)) }
        }
        if (!open) return@Column
        Column(
            Modifier.fillMaxWidth().heightIn(max = metrics.touch * 4).verticalScroll(rememberScrollState())
                .padding(start = metrics.s + metrics.xs, end = metrics.s + metrics.xs, bottom = metrics.s),
        ) {
            for (s in steps) TodoStep(s, type, maxLines = 2, modifier = Modifier.padding(bottom = metrics.xs))
        }
    }
}

/** One step: its mark, its text — strong while pending or under way, struck through once done. */
@Composable
private fun TodoStep(step: JsonObject, type: HirdType, maxLines: Int, modifier: Modifier = Modifier) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val state = step["state"].str
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        val (glyph, color) = when (state) {
            "done" -> "✓" to c.muted
            "active" -> "●" to c.accent
            else -> "○" to c.muted
        }
        T(glyph, type.small, color, modifier = Modifier.padding(end = metrics.s))
        val style = if (state == "done") type.small.copy(textDecoration = TextDecoration.LineThrough) else type.small
        T(step["text"].str, style, if (state == "done") c.muted else c.text, maxLines = maxLines, weight = if (state == "active") FontWeight.SemiBold else null)
    }
}

@Composable
private fun RunningCommands(strip: JsonObject?, type: HirdType, act: (ActionItem) -> Unit) {
    strip ?: return
    val c = LocalHird.current
    Row(Modifier.fillMaxWidth().clickable { act(ActionItem("toggleCommands", "", true, null, false, null, emptyList(), false)) }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        T(strip["title"].str, type.composerAction, weight = FontWeight.SemiBold)
    }
    for (r in strip["rows"].objects) {
        Row(Modifier.fillMaxWidth().padding(start = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                T(r["label"].str, type.mono.copy(fontSize = 15.sp), maxLines = 1)
                r["detail"].text?.let { T(it, type.small, c.muted, maxLines = 1) }
            }
            for (a in ActionItem.list(r["actions"])) TextAction(a.label, a.enabled, style = type.ui) { act(a) }
        }
    }
    strip["log"].obj()?.let { log ->
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(6.dp)).background(c.input).padding(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                T(log["title"].str, type.mono, modifier = Modifier.weight(1f), maxLines = 1)
                ActionItem.of(log["close"])?.let { a -> TextAction(a.label, a.enabled, style = type.small) { act(a) } }
            }
            log["status"].text?.let { T(it, type.small, c.muted) }
            log["output"].text?.let { T(it.takeLast(4000), type.monoSmall, modifier = Modifier.heightIn(max = 220.dp)) }
        }
    }
}

@Composable
private fun Queue(composer: JsonObject, act: (ActionItem) -> Unit) {
    val queue = composer["queue"].objects
    if (queue.isEmpty()) return
    val c = LocalHird.current
    val type = LocalType.current
    Row(Modifier.padding(top = 8.dp, bottom = 2.dp), verticalAlignment = Alignment.CenterVertically) {
        T("Queued · ${queue.size}", type.ui.copy(fontSize = 15.sp), weight = FontWeight.SemiBold)
        T(" · sent when the turn ends", type.ui, c.muted)
    }
    for (q in queue) {
        Row(Modifier.fillMaxWidth().heightIn(min = 40.dp).alpha(if (q["busy"].flag()) 0.6f else 1f), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                T(q["label"].str, type.ui.copy(fontSize = 15.sp), maxLines = 1)
                q["detail"].text?.let { T(it, type.small, c.muted, maxLines = 1) }
            }
            for (a in ActionItem.list(q["actions"])) {
                if (a.id.startsWith("queueCancel")) Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable(enabled = a.enabled) { act(a) }.padding(10.dp)) { Icon(YIcon.Close, c.text, size = 16.dp) }
                else TextAction(a.label, a.enabled, style = type.ui) { act(a) }
            }
        }
    }
}

@Composable
private fun Editor(composer: JsonObject, key: String, send: (String, Any?) -> Unit, history: JsonElement?, onControls: (() -> Unit)? = null) {
    val c = LocalHird.current
    val type = LocalType.current
    val remote = composer["text"]?.str
    val textKey = composer["textKey"].text
    val revision = composer["textRevision"].long
    val editable = composer["editable"].flag(true)
    // The field is the source of truth while typing. An echo of one of our
    // own edits (or of the text we last adopted) is ignored; any other text from the controller
    // (sent, cleared, a queued message opened for editing) replaces the field.
    var value by remember(key, textKey) {
        val initial = composer["localText"]?.str ?: remote.orEmpty()
        mutableStateOf(TextFieldValue(initial, TextRange(initial.length)))
    }
    val state = remember(key, textKey) { EditEcho(remote, revision) }
    LaunchedEffect(state, remote, revision) {
        if (remote != null && state.adopt(remote, revision) && remote != value.text) {
            value = TextFieldValue(remote, TextRange(remote.length))
        }
    }
    val sendEdit = { text: String, caret: Int ->
        if (revision == null) state.edit(text)
        send("composer.edit", mapOf("key" to key, "textKey" to textKey, "textRevision" to revision,
            "text" to text, "caret" to caret, "local" to true))
    }
    // `insert` {id, text}: put text at the caret once (a skill, a file mention, a paste).
    val insert = composer["insert"].obj()
    LaunchedEffect(state, insert?.get("id").text) {
        val id = insert?.get("id").text ?: return@LaunchedEffect
        val text = insert["text"].text ?: return@LaunchedEffect
        if (!editable || id in state.inserted) return@LaunchedEffect
        state.inserted += id
        val sel = value.selection
        val next = value.text.replaceRange(sel.min, sel.max, text)
        value = TextFieldValue(next, TextRange(sel.min + text.length))
        sendEdit(next, sel.min + text.length)
    }
    val focusRequester = remember { androidx.compose.ui.focus.FocusRequester() }
    val focusRequested = composer["focus"].flag()
    val focusRequests = remember { ComposerFocusRequests(newDraft = key.startsWith("new:")) }
    LaunchedEffect(focusRequested, editable) {
        val focus = focusRequests.update(focusRequested, editable)
        if (focus) runCatching { focusRequester.requestFocus() }
        if (focusRequested) send("shell.focusComposerDone", null)
    }
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(8.dp)
    val setText: (String, Int) -> Unit = { next, caret ->
        value = TextFieldValue(next, TextRange(caret.coerceIn(0, next.length)))
        sendEdit(next, caret)
    }
    // `!` mode (P346): a draft that starts with `!` on a target that can run commands.
    val shell = composer["shellCapable"].flag() && value.text.startsWith("!")
    val voice = composer["voice"].obj()
    val provisional = if (shell || voice == null || voice["state"].str !in setOf("starting", "listening", "stopping")) null
        else Provisional.of(value.text, value.selection.min, voice["partial"].text)
    val shellView = composer["shell"].obj()
    if (!composer["btwCommand"].flag() && !value.text.startsWith("/btw ", ignoreCase = true)) {
        SkillPicker(composer, key, value, send, setText)
        FilePicker(composer, key, value, focused, send, setText)
    }
    if (shell) {
        Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            T(">_", type.mono, c["HirdShell"])
            Spacer(Modifier.width(8.dp))
            T(shellView?.get("prompt").str, type.mono, c.muted, maxLines = 1, modifier = Modifier.weight(1f))
            Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable { setText(value.text.removePrefix("!"), 0) }.padding(8.dp)) { Icon(YIcon.Close, c.muted, size = 15.dp) }
        }
    }
    // Folded (P626): the buttons sit on the editor's row. The editor keeps its place in the tree
    // either way, so folding (which the keyboard opening causes) does not take its focus.
    val folded = onControls != null
    // (The editor's block below keeps its indentation so its lines stay as they were.)
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
    Box(
        Modifier.weight(1f).padding(top = LocalMetrics.current.s).clip(shape).background(c.input)
            .then(if (focused) Modifier.border(2.dp, c.focus, shape) else Modifier)
            .heightIn(min = 52.dp).padding(horizontal = 14.dp, vertical = 14.dp),
    ) {
        if (value.text.isEmpty()) T(composer["placeholder"].str, type.prose, c.muted, maxLines = 1)
        BasicTextField(
            value, { v ->
                val changed = v.text != value.text
                value = v
                if (changed) sendEdit(v.text, v.selection.end)
                else send("composer.caret", mapOf("key" to key, "caret" to v.selection.end))
            },
            enabled = editable, maxLines = if (onControls != null) 1 else 5, interactionSource = interaction,
            // A command is typed as is: no capital first letter, no autocorrect.
            keyboardOptions = if (shell) androidx.compose.foundation.text.KeyboardOptions(capitalization = androidx.compose.ui.text.input.KeyboardCapitalization.None,
                autoCorrectEnabled = false, keyboardType = androidx.compose.ui.text.input.KeyboardType.Ascii)
                else androidx.compose.foundation.text.KeyboardOptions(capitalization = androidx.compose.ui.text.input.KeyboardCapitalization.Sentences),
            textStyle = (if (shell) type.mono.copy(fontSize = 15.sp) else type.prose).copy(color = c.text), cursorBrush = SolidColor(c.text),
            // Dictation: the words heard so far, muted, in place at the caret (docs/07-ui.md#voice-input).
            visualTransformation = provisional?.let { p -> ProvisionalWords(p, c.muted) } ?: androidx.compose.ui.text.input.VisualTransformation.None,
            modifier = Modifier.fillMaxWidth().focusRequester(focusRequester),
        )
    }
    if (folded) Column { ButtonRow(composer, key, send, shell, value.text.isEmpty(), history, onControls, clear = { setText("", 0) }) { text -> setText(text, text.length) } }
    }
    if (shell && !folded) shellView?.get("hint").text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = LocalMetrics.current.xs, start = LocalMetrics.current.xs)) }
    if (!folded) ButtonRow(composer, key, send, shell, value.text.isEmpty(), history, null, clear = { setText("", 0) }) { text -> setText(text, text.length) }
}

/** Focus is an edge-triggered command, not a property to restore when mounting an editor.
 * Navigation can initially display the previous frame, including its already-issued request.
 * Creating a new draft is an explicit typing action, so its initial request is allowed.
 */
internal class ComposerFocusRequests(private val newDraft: Boolean = false) {
    private var previous: Boolean? = null

    fun update(requested: Boolean, editable: Boolean): Boolean {
        val focus = (previous == false || previous == null && newDraft) && requested && editable
        previous = requested
        return focus
    }
}

/** Our edits not yet echoed by the controller, and the text it last confirmed. */
private class EditEcho(private var server: String?, private var revision: Long?) {
    private val pending = ArrayList<String>()
    val inserted = HashSet<String>()
    fun edit(text: String) { pending += text; if (pending.size > 64) pending.removeAt(0) }
    /** Whether [remote] is new text to show (not an echo). */
    fun adopt(remote: String, nextRevision: Long?): Boolean {
        if (nextRevision != revision) {
            revision = nextRevision
            server = remote
            pending.clear()
            return true
        }
        if (remote == server) return false
        val i = pending.indexOf(remote)
        server = remote
        if (i >= 0) { repeat(i + 1) { pending.removeAt(0) }; return false }
        pending.clear()
        return true
    }
}

/** An attachment row: thumbnail or mark, label, progress or detail, actions (Retry, ✕). */
@Composable
private fun AttachmentRow(row: JsonObject, act: (ActionItem) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val thumb = row["thumbnail"].obj()
    val bitmap = remember(thumb) { thumb?.let { decodeThumbnail(it) } }
    Row(Modifier.padding(top = 6.dp).clip(RoundedCornerShape(6.dp)).background(c.raised).padding(6.dp), verticalAlignment = Alignment.CenterVertically) {
        if (bitmap != null) androidx.compose.foundation.Image(bitmap, null, Modifier.size(40.dp).clip(RoundedCornerShape(4.dp)))
        else Icon(if (row["image"].flag()) YIcon.Image else YIcon.File, c.muted, size = 20.dp, strokeWidth = 1.6f)
        Spacer(Modifier.width(8.dp))
        Column(Modifier.widthIn(max = 220.dp)) {
            T(row["label"].str, type.mono, maxLines = 1)
            val progress = row["progress"].double
            val detail = progress?.let { "${(it * 100).toInt()}%" } ?: row["detail"].text
            detail?.let { T(it, type.small, if (row["error"].flag()) c.failure else c.muted, maxLines = 2) }
        }
        for (a in ActionItem.list(row["actions"])) {
            if (a.label == "✕" || a.label.equals("Remove", true)) Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable(enabled = a.enabled) { act(a) }.padding(8.dp)) { Icon(YIcon.Close, c.text, size = 15.dp) }
            else TextAction(a.label, a.enabled, style = type.small) { act(a) }
        }
    }
}

/** `{width, height, pixels}`: base64 premultiplied BGRA, at most 160 × 160 (decoded by the controller). */
private fun decodeThumbnail(t: JsonObject): androidx.compose.ui.graphics.ImageBitmap? {
    val w = t["width"].int ?: return null
    val h = t["height"].int ?: return null
    if (w !in 1..160 || h !in 1..160) return null
    val bytes = runCatching { android.util.Base64.decode(t["pixels"].str, android.util.Base64.DEFAULT) }.getOrNull() ?: return null
    if (bytes.size != w * h * 4) return null
    val px = IntArray(w * h) { i ->
        val o = i * 4
        val bl = bytes[o].toInt() and 255; val g = bytes[o + 1].toInt() and 255; val r = bytes[o + 2].toInt() and 255; val al = bytes[o + 3].toInt() and 255
        fun un(v: Int) = if (al == 0) 0 else minOf(255, v * 255 / al)
        (al shl 24) or (un(r) shl 16) or (un(g) shl 8) or un(bl)
    }
    return android.graphics.Bitmap.createBitmap(px, w, h, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap()
}

@Composable
private fun ButtonRow(composer: JsonObject, key: String, send: (String, Any?) -> Unit, shell: Boolean, empty: Boolean, history: JsonElement?, onControls: (() -> Unit)?, clear: () -> Unit, recall: (String) -> Unit) {
    val act: (ActionItem) -> Unit = { a -> if (a.enabled) send("composer.action", mapOf("key" to key, "id" to a.id)) }
    var historySheet by remember(key, shell) { mutableStateOf(false) }
    var attachMenu by remember { mutableStateOf(false) }
    val c = LocalHird.current
    val type = LocalType.current
    val sendA = if (shell) ActionItem.of(composer["shell"]["run"]) ?: ActionItem.of(composer["send"]) else ActionItem.of(composer["send"])
    val now = if (shell) null else ActionItem.of(composer["sendNow"])
    val stop = ActionItem.of(composer["stop"])
    var turnStopToken by remember(key) { mutableStateOf<String?>(null) }
    val turnAcknowledged = composer["turnStopToken"].text
    val turnStopping = turnStopToken != null && turnStopToken != turnAcknowledged
    var turnStopError by remember(key) { mutableStateOf<String?>(null) }
    LaunchedEffect(turnStopToken, turnAcknowledged) {
        val token = turnStopToken ?: return@LaunchedEffect
        if (token != turnAcknowledged) {
            kotlinx.coroutines.delay(15_000)
            turnStopError = "Could not confirm that the turn stopped."
        }
        turnStopToken = null
    }
    val attach = ActionItem.of(composer["attach"])
    val editable = composer["editable"].flag(true)
    val voice = composer["voice"].obj()
    val appContext = androidx.compose.ui.platform.LocalContext.current.applicationContext
    val voiceUi = remember(key) { VoiceUi(key, send) { dev.hird.android.core.VoiceLanguage.current(appContext) } }
    SideEffect { voiceUi.updateSender(send) }
    // Folded (P626) the row sits after the editor: no spacer, and dictation, calls, clear and
    // history wait until the keyboard closes.
    val folded = onControls != null
    Row(if (folded) Modifier.padding(top = LocalMetrics.current.s) else Modifier.fillMaxWidth().padding(top = LocalMetrics.current.composerRowGap), verticalAlignment = Alignment.CenterVertically) {
        // + attaches; touch and hold offers Paste, which goes through the controller (a large
        // paste then offers Attach as file, as on desktop).
        if (!shell) attach?.let { a ->
            Box(Modifier.size(44.dp).clip(RoundedCornerShape(6.dp)).tapAndHold({ if (a.enabled && editable) act(a) }, { attachMenu = true }), contentAlignment = Alignment.Center) {
                Icon(YIcon.Plus, c.text, size = 22.dp)
            }
        }
        Spacer(Modifier.width(4.dp))
        sendA?.let { a -> PrimaryButton(a.label, a.enabled && editable) { send("composer.send", mapOf("key" to key)) } }
        now?.takeIf { it.enabled }?.let { a -> TextAction(a.label, editable) { send("composer.sendNow", mapOf("key" to key)) } }
        stop?.let { a ->
            TextAction(if (turnStopping) "Stopping…" else a.label, editable && a.enabled && !turnStopping) {
                if (turnStopToken == null || turnStopToken == composer["turnStopToken"].text) {
                    val token = java.util.UUID.randomUUID().toString()
                    turnStopError = null
                    turnStopToken = token
                    send("composer.stop", mapOf("key" to key, "stopToken" to token, "turnId" to composer["stopTurnId"].text))
                }
            }
        }
        ActionItem.of(composer["cancelEdit"])?.let { a -> TextAction(a.label, a.enabled && editable) { act(a) } }
        if (!folded) Spacer(Modifier.weight(1f))
        // Clear the draft: shown whenever there is text (leaving `!` mode too, since the `!` goes).
        // Dictation (voice input): on every composer, a draft's too; disabled with the reason when no
        // connected machine can transcribe (P392).
        // The microphone is the call's while one runs (docs/plan/voice-call.md): no dictation then.
        if (voice != null && !shell && !folded) VoiceButton(voice, voiceUi, editable && !dev.hird.android.core.CallManager.phase.live && !dev.hird.android.core.CallManager.closing, composer["voiceStopToken"].text)
        // A voice call with the thread, only where the composer carries `call` (the capability).
        if (!shell && !folded) CallButton(composer, key, editable)
        if (!empty && editable && !folded) IconButton(YIcon.Close, "Clear the message") { clear() }
        // Folded (P626): model, effort, mode and the rest behind one button.
        onControls?.let { IconButton(YIcon.Controls, "Model and controls", onClick = it) }
        if (!folded && (if (shell) composer["shell"]["history"].list.isNotEmpty() else empty)) {
            IconButton(YIcon.History, if (shell) "Command history" else "Message history") {
                if (!shell) send("composer.loadHistory", null)
                historySheet = true
            }
        }
    }
    if (historySheet) {
        val list = if (shell) composer["shell"]["history"].list else history.list
        val items = list.mapIndexedNotNull { i, m -> m.text?.let { ActionItem("h$i", it.lineSequence().first().take(120), true, null, false, null, emptyList(), false) } }
        val rows = items.ifEmpty {
            val label = if (!shell && history !is JsonArray) "Loading message history…" else "No messages in history"
            listOf(ActionItem("empty", label, false, null, false, null, emptyList(), false))
        }
        ActionSheet(if (shell) "Commands run here" else "Sent from here", rows, { historySheet = false }) { a ->
            a.id.removePrefix("h").toIntOrNull()?.let(list::getOrNull)?.text?.let { recall(if (shell) "!$it" else it) }
        }
    }
    if (attachMenu) ActionSheet(null, listOfNotNull(attach, ActionItem.of(composer["paste"])), { attachMenu = false }) { act(it) }
    if (voice != null && !shell && !folded) VoiceStatus(voice, voiceUi, composer["voiceStopToken"].text)
    turnStopError?.let { T(it, type.small, c.failure) }
    if (!folded) composer["hint"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = LocalMetrics.current.hair, start = LocalMetrics.current.xs)) }
}

/**
 * The control row, compact for a phone: one line of icons, no sideways scrolling. The model is
 * the harness logo and the model's name; effort a brain and the level's initial on its colour;
 * speed the bolt; mode a shield (in the failed colour when it bypasses approvals); agents a bot
 * (with "?" while it asks); fork the fork. Each opens the same sheet as before, titled in words.
 */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
private fun ControlRow(composer: JsonObject, act: (ActionItem) -> Unit, logo: Pair<String, Color?>?, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    var open by remember { mutableStateOf<ActionItem?>(null) }
    val controls = orderedControls(composer)
    val plan = composer["planning"]
    @Composable fun PlanControl() {
        if (!plan["available"].flag()) return
        val active = plan["enabled"].flag()
        val waiting = plan["awaiting"].flag()
        val talkback = when {
            active -> "Turn Plan off"
            else -> "Turn Plan on"
        } + if (plan["nextTurn"].flag()) "; applies to the next turn" else ""
        Box(Modifier.size(48.dp).clip(RoundedCornerShape(6.dp))
            .clickable(enabled = plan["canToggle"].flag(), onClickLabel = talkback) {
                send("planning.toggle", null)
            }.semantics { contentDescription = talkback }, contentAlignment = Alignment.Center) {
            Icon(YIcon.File, if (active) c.accent else c.muted, size = 18.dp)
            if (waiting) Box(Modifier.align(Alignment.TopEnd).padding(10.dp).size(4.dp)
                .clip(RoundedCornerShape(50)).background(c.warning))
        }
    }
    androidx.compose.foundation.layout.FlowRow(Modifier.fillMaxWidth().padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
        if (controls.none { it["id"].str == "effort" }) PlanControl()
        for (ctl in controls) {
            val a = ActionItem.of(ctl) ?: continue
            val warn = ctl["warn"].flag()
            val ink = if (warn) c.failure else c.text
            val selected = a.children.firstOrNull { it.checked == true }
            Row(Modifier.clip(RoundedCornerShape(6.dp)).clickable(enabled = a.enabled) { if (a.children.isNotEmpty()) open = a else act(a) }
                .semantics { contentDescription = a.detail ?: a.label }
                .heightIn(min = 40.dp).padding(horizontal = 7.dp).alpha(if (a.enabled) 1f else 0.5f), verticalAlignment = Alignment.CenterVertically) {
                when (ctl["id"].str) {
                    "model" -> {
                        if (logo != null) { Logo(logo.first, logo.second ?: c.text, size = 16.dp); Spacer(Modifier.width(6.dp)) }
                        T(if (logo != null) ControlIcons.modelName(a.label) else a.label, type.ui.copy(fontSize = 14.sp), ink, maxLines = 1)
                    }
                    "effort" -> {
                        Icon(YIcon.Brain, c.text, size = 17.dp, strokeWidth = 1.7f)
                        Spacer(Modifier.width(4.dp))
                        val index = a.children.indexOfFirst { it.checked == true }
                        val fill = ControlIcons.EffortScale[ControlIcons.effortStep(index, a.children.size)]
                        Box(Modifier.clip(RoundedCornerShape(4.dp)).background(Color(fill)).padding(horizontal = 6.dp, vertical = 1.dp), contentAlignment = Alignment.Center) {
                            T(ControlIcons.initial(selected?.label ?: a.label), type.small.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), Color(ControlIcons.inkOn(fill)))
                        }
                    }
                    "fast" -> if (a.checked == true) Icon(YIcon.BoltFilled, c["HirdFast"], size = 18.dp) else Icon(YIcon.Bolt, c.muted, size = 18.dp, strokeWidth = 1.7f)
                    "speed" -> when (ctl["tone"].text) {
                        "ultrafast" -> Icon(YIcon.BoltFilled, c["HirdUltrafast"], size = 18.dp)
                        "fast" -> Icon(YIcon.BoltFilled, c["HirdFast"], size = 18.dp)
                        else -> Icon(YIcon.Bolt, c.muted, size = 18.dp, strokeWidth = 1.7f)
                    }
                    "mode" -> {
                        Icon(YIcon.Shield, ink, size = 17.dp, strokeWidth = 1.7f)
                        if (warn) { Spacer(Modifier.width(3.dp)); Icon(YIcon.Warning, c.failure, size = 13.dp) }
                    }
                    "agents" -> Box {
                        Icon(YIcon.Bot, c.text, size = 18.dp, strokeWidth = 1.7f)
                        // Asking first: a small question mark on the bot.
                        if (selected?.id?.endsWith(":ask") == true || (selected == null && a.label.contains("ask"))) {
                            T("?", type.small.copy(fontSize = 10.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), c.warning,
                                modifier = Modifier.align(Alignment.TopEnd).offset(x = 5.dp, y = (-5).dp))
                        }
                    }
                    "fork" -> Icon(YIcon.Fork, c.text, size = 17.dp, strokeWidth = 1.7f)
                    else -> T(a.label, type.ui.copy(fontSize = 14.sp), ink, maxLines = 1)
                }
                if (a.children.isNotEmpty() && ctl["id"].str == "model") {
                    val metrics = LocalMetrics.current
                    Spacer(Modifier.width(metrics.modelCaretGap))
                    Icon(YIcon.ModelCaret, ink, size = metrics.modelCaret)
                }
            }
            if (a.id == "effort") PlanControl()
        }
        composer["contextPercent"].double?.let {
            T("${it.toInt()}%", type.small.copy(fontSize = 13.sp), c.muted, modifier = Modifier.padding(horizontal = 7.dp))
        }
    }
    composer["note"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(horizontal = 8.dp)) }
    open?.let { ctl -> ActionSheet(ctl.detail ?: ctl.label, ctl.children, { open = null }) { act(it) } }
}

/** The skill picker (`/` at the start, `$` inside): the controller's rows, inserted in place of [start, end). */
@Composable
private fun SkillPicker(composer: JsonObject, key: String, value: TextFieldValue, send: (String, Any?) -> Unit, setText: (String, Int) -> Unit) {
    val skills = composer["skills"].obj() ?: return
    val c = LocalHird.current
    val type = LocalType.current
    val status = skills["status"].str
    Column(Modifier.fillMaxWidth().padding(top = 8.dp).clip(RoundedCornerShape(8.dp)).background(c.raised).heightIn(max = 260.dp).verticalScroll(rememberScrollState()).padding(vertical = 4.dp)) {
        Row(Modifier.fillMaxWidth().padding(start = 14.dp), verticalAlignment = Alignment.CenterVertically) {
            T(when (status) { "loading" -> "Loading skills…"; "failed" -> skills["message"].text ?: "Skills could not be loaded"; else -> skills["message"].text ?: "" },
                type.small, if (status == "failed") c.failure else c.muted, modifier = Modifier.weight(1f))
            if (status == "failed") TextAction("Retry", style = type.small) { send("composer.skillRetry", mapOf("key" to key)) }
            Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable { send("composer.skillDismiss", mapOf("key" to key)) }.padding(10.dp)) { Icon(YIcon.Close, c.muted, size = 14.dp) }
        }
        val start = skills["start"].int ?: 0
        val end = skills["end"].int ?: 0
        for (r in skills["rows"].objects) {
            Row(Modifier.fillMaxWidth().clickable {
                val text = value.text
                if (start in 0..end && end <= text.length) {
                    val insert = r["insert"].str
                    setText(text.replaceRange(start, end, insert), start + insert.length)
                }
            }.heightIn(min = 44.dp).padding(horizontal = 14.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Row { T(r["label"].str, type.mono); r["hint"].text?.let { T("  $it", type.mono, c.muted) } }
                    r["detail"].text?.let { T(it, type.small, c.muted, maxLines = 2) }
                }
                r["scope"].text?.let { T(it, type.small, c.muted) }
            }
        }
    }
}

/** The `@` file picker: the token at the caret is the query (`composer.fileQuery`). */
@OptIn(kotlinx.coroutines.FlowPreview::class)
@Composable
private fun FilePicker(composer: JsonObject, key: String, value: TextFieldValue, focused: Boolean, send: (String, Any?) -> Unit, setText: (String, Int) -> Unit) {
    if (composer["fileScope"].text == null) return
    val c = LocalHird.current
    val type = LocalType.current
    val text = value.text
    val caret = value.selection.end
    var start = caret
    while (start > 0 && !text[start - 1].isWhitespace()) start--
    val token = if (focused && value.selection.collapsed && start < caret && text[start] == '@' && !(start + 1 < caret && text[start + 1] == '"')) start to text.substring(start + 1, caret) else null
    var dismissed by remember { mutableStateOf<Pair<Int, String>?>(null) }
    LaunchedEffect(token) {
        if (token == null || token == dismissed) return@LaunchedEffect
        kotlinx.coroutines.delay(200)
        send("composer.fileQuery", mapOf("key" to key, "query" to token.second))
    }
    if (token == null || token == dismissed) return
    val search = composer["filePicker"].obj()
    val matches = search?.get("query").text == token.second || (search?.get("query").str == "" && token.second == "")
    Column(Modifier.fillMaxWidth().padding(top = 8.dp).clip(RoundedCornerShape(8.dp)).background(c.raised).heightIn(max = 260.dp).verticalScroll(rememberScrollState()).padding(vertical = 4.dp)) {
        Row(Modifier.fillMaxWidth().padding(start = 14.dp), verticalAlignment = Alignment.CenterVertically) {
            T(if (matches) search?.get("hint").text ?: "" else "Finding files…", type.small, c.muted, modifier = Modifier.weight(1f))
            Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable { dismissed = token }.padding(10.dp)) { Icon(YIcon.Close, c.muted, size = 14.dp) }
        }
        if (matches) for (e in search?.get("entries").objects) {
            Column(Modifier.fillMaxWidth().clickable {
                var end = caret
                while (end < text.length && !text[end].isWhitespace()) end++
                val ref = e["reference"].str.let { if (end == text.length) "$it " else it }
                setText(text.replaceRange(token.first, end, ref), token.first + ref.length)
            }.heightIn(min = 44.dp).padding(horizontal = 14.dp, vertical = 4.dp)) {
                T(e["name"].str, type.mono)
                T(e["path"].str, type.small, c.muted, maxLines = 1)
            }
        }
    }
}
