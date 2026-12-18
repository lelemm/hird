package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import dev.hird.android.ui.transcript.peerHeaderRuns
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.objects
import dev.hird.android.core.scalar
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** Local, per-row UI state kept across frames. */
@Stable
class RowState {
    val expanded = mutableStateMapOf<String, Boolean>()
    val selected = mutableStateMapOf<String, Set<String>>()
    val other = mutableStateMapOf<String, String>()
    val fields = mutableStateMapOf<String, String>()
    /** An external dialog's entered values, by input id (P418); in memory only. */
    val dialog = mutableStateMapOf<String, Any?>()
    var showStamp by mutableStateOf(false)
}

@Stable
class TranscriptStates {
    private val map = HashMap<String, RowState>()
    fun of(thread: String, row: String) = map.getOrPut("$thread\u0000$row") { RowState() }
}

private val CardKinds = setOf("workflow", "artifact", "approval", "permission", "scheduleProposal", "question", "form", "budget", "dialog")

internal fun isTranscriptCard(kind: String) = kind in CardKinds
private val ProseKinds = setOf("agent", "task", "notice", "file", "mesh")
private val ActivityKinds = setOf("call", "tool", "activity", "worked", "changes")

/**
 * One transcript row, drawn from its data as `TranscriptRowView` draws it. [send] carries a
 * `transcript.action` payload: `{id: actionId, action, threadId, answers?, fields?}`.
 */
@Composable
fun TranscriptRow(row: JsonObject, threadId: String, state: RowState, send: (Map<String, Any?>) -> Unit) {
    val kind = row["kind"].str
    val submit: (ActionItem, Boolean) -> Unit = { a, draft -> if (a.enabled && a.id.isNotEmpty()) send(transcriptActionPayload(row, threadId, a, draft, state)) }
    CompositionLocalProvider(LocalTranscriptPill provides submit) {
        when {
            kind == "shell" -> ShellRow(row, state, submit)
            kind == "user" -> UserRow(row, state, submit)
            kind == "request" -> GenericTranscriptRow(row, threadId, state, send)
            isTranscriptCard(kind) -> CardRow(row, threadId, state, submit)
            kind in ActivityKinds -> ActivityRow(row, state, submit)
            kind == "handoff" -> HandoffRow(row)
            kind == "compaction" -> T(row["divider"].str, LocalType.current.small, LocalHird.current.muted)
            kind in ProseKinds -> ProseRow(row, kind, state, submit)
            else -> GenericTranscriptRow(row, threadId, state, send)
        }
    }
}

@Composable
private fun GenericTranscriptRow(row: JsonObject, threadId: String, state: RowState, send: (Map<String, Any?>) -> Unit) {
    val questions = row["questions"].list
    val fields = row["fields"].list
    val supported = buildSet {
        if (questions.isNotEmpty() && questions.all(::supportsRequestQuestion)) add("question")
        if (fields.isNotEmpty() && fields.all { it["id"].text != null && it["label"].text != null && it["value"].scalar != null }) add("fields")
    }
    val read = dev.hird.android.ui.transcript.PublicRow.read(row, supported)
    val model = read.copy(actions = questionActions(read.actions, row, state))
    val form: @Composable () -> Unit = {
        DisableSelection {
            if ("question" in supported) Questions(row, state)
            if ("fields" in supported) Fields(row, state)
        }
    }
    PublicRowContent(model, form) { action ->
        send(transcriptActionPayload(row, threadId, action, true, state) + ("fallback" to true))
    }
    RawDetails(row)
}

@Composable
internal fun PublicRowContent(
    model: dev.hird.android.ui.transcript.PublicRow,
    fields: @Composable () -> Unit = {},
    onAction: (ActionItem) -> Unit,
) {
    val c = LocalHird.current
    val type = LocalType.current
    Column(Modifier.fillMaxWidth().padding(vertical = LocalMetrics.current.xs)) {
        T(model.summary, type.ui, c.tone(model.tone, c.text), weight = FontWeight.SemiBold)
        model.state?.let { T(it, type.small, c.muted) }
        if (model.incompatible && model.summary != "This item needs a newer HIRD.") {
            T("This item needs a newer HIRD.", type.small, c.muted)
        }
        model.limitation?.let { T(it, type.small, c.muted) }
        fields()
        ActionButtons(model.actions, { action, _ -> onAction(action) }, stacked = true)
    }
}

private val QuestionDismissalActions = setOf("dismissQuestion", "cancelQuestionDismissal", "confirmQuestionDismissal")

internal fun transcriptActionPayload(row: JsonObject, threadId: String, a: ActionItem, includeDraft: Boolean, state: RowState): Map<String, Any?> {
    val out = linkedMapOf<String, Any?>("id" to (row["actionId"].text ?: row["id"].str), "action" to a.id, "threadId" to threadId)
    if (a.id == row["rawTool"]["id"].text) row["rawTool"]["itemId"].text?.let { out["id"] = it }
    // Declining is not answering. Don't include draft values, even on a fallback row.
    if (!includeDraft || a.id in QuestionDismissalActions || a.id.startsWith("confirmQuestionDismissalAndStop:")) return out
    // An external dialog's button (P418): the values entered go with it.
    if (a.id.startsWith("dialog:")) { out["values"] = dev.hird.android.core.DialogValues.payload(row["dialog"]["layout"], state.dialog); return out }
    val answers = linkedMapOf<String, Any?>()
    for (q in row["questions"].objects) {
        val qid = q["id"].text ?: continue
        val sel = state.selected[qid].orEmpty().sorted()
        val hasOther = q["allowOther"].flag() || q["options"].list.isEmpty()
        val other = state.other[qid]?.takeIf { hasOther && it.isNotEmpty() }
        if (sel.isEmpty() && other == null && qid !in state.selected && qid !in state.other) continue
        answers[qid] = mapOf("selected" to sel, "other" to other)
    }
    val values = linkedMapOf<String, Any>()
    for (f in row["fields"].objects) {
        val fid = f["id"].text ?: continue
        when (f["type"].text) {
            "text" -> { values[fid] = state.fields[fid] ?: f["value"].scalar ?: ""; continue }
            "toggle" -> { values[fid] = (state.fields[fid] ?: f["value"].scalar) == "true"; continue }
        }
        var v = (state.fields[fid] ?: f["value"].scalar ?: "").toLongOrNull() ?: continue
        f["min"].scalar?.toLongOrNull()?.let { v = maxOf(v, it) }
        f["max"].scalar?.toLongOrNull()?.let { v = minOf(v, it) }
        values[fid] = v
    }
    if (answers.isNotEmpty()) out["answers"] = answers
    if (values.isNotEmpty()) out["fields"] = values
    return out
}

@Composable
private fun UserRow(row: JsonObject, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    val parts = row["parts"].objects
    val context = parts.filter { it["kind"].str == "detail" }
    val contextOnly = row["contextOnly"].flag()
    BoxWithConstraints(Modifier.fillMaxWidth().padding(vertical = m.xs)) {
        val max = if (contextOnly) maxWidth else maxWidth * 0.8f
        val align = if (contextOnly) Alignment.Start else Alignment.End
        Column(Modifier.align(if (contextOnly) Alignment.TopStart else Alignment.TopEnd).widthIn(max = max), horizontalAlignment = align) {
            if (!contextOnly) {
                Column(Modifier.clip(RoundedCornerShape(m.cardRadius)).background(c.user)
                    .clickable { state.showStamp = !state.showStamp }.padding(horizontal = m.cardPadX, vertical = m.cardPadY)) {
                    Body(row, "user", type.prose)
                    Parts(parts.filter { it["kind"].str != "detail" }, true, state, submit)
                    Attachments(row, submit)
                }
            }
            if (context.isNotEmpty()) {
                Disclosure(
                    row["contextDisclosure"]["closed"].text ?: "Context",
                    row["contextDisclosure"]["open"].text ?: "Hide context",
                    state, "context", false,
                ) {
                    DetailSurface {
                        for (part in context) {
                            part["label"].text?.let { T(it, type.small, c.muted) }
                            T(part["text"].str, type.ui, c.muted)
                        }
                    }
                }
            }
            val status = row["status"].text
            val stamp = row["stamp"].text?.takeIf { state.showStamp }
            DisableSelection {
                status?.let { T(it, type.small, c.tone(row["tone"].text, c.muted), modifier = Modifier.padding(top = m.hair)) }
                if (state.showStamp) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(m.xs)) {
                        CopyMessage(row)
                        stamp?.let { T(it, type.small, c.muted) }
                    }
                    row["sentFrom"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = m.hair)) }
                }
            }
            Actions(row, submit, stacked = false)
        }
    }
}

@Composable
internal fun Body(row: JsonObject, kind: String, style: androidx.compose.ui.text.TextStyle, color: Color = LocalHird.current.text) {
    val markdown = row["markdown"].flag(kind == "agent" || kind == "task" || kind == "handoff")
    val text = row["text"].text
    if (markdown || row["textBlocks"].list.isNotEmpty()) Blocks(row["textBlocks"], text, style, color)
    else if (text != null) T(text, style, color)
}

@Composable
private fun ProseRow(row: JsonObject, kind: String, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    val task = kind == "task"
    val notice = kind == "notice"
    var modifier = Modifier.fillMaxWidth().padding(vertical = m.xs)
    if (task) modifier = modifier.clip(RoundedCornerShape(m.controlRadius)).background(c.input)
        .padding(horizontal = m.cardPadX, vertical = m.cardPadY)
    val tone = if (notice) c.muted else c.tone(row["tone"].text, if (kind in setOf("file", "mesh")) c.muted else c.text)
    Column(modifier.clickable(enabled = row["stamp"].text != null) { state.showStamp = !state.showStamp }) {
        row["taskPeer"].obj()?.let { peer ->
            val a = ActionItem.of(peer)
            val prefix = peer["headingPrefix"].text
            val name = peer["inlineName"].text ?: peer["label"].str
            val suffix = peer["suffix"].text
            val text = buildAnnotatedString {
                if (prefix != null || suffix != null) {
                    prefix?.let { append(it.trimEnd() + " ") }
                    appendPeerName(a, name, c.text, submit)
                    suffix?.let { append(" " + it.trimStart()) }
                } else {
                    for (run in peerHeaderRuns(peer["heading"].text, name, peer["machine"].text)) {
                        if (run.name) appendPeerName(a, run.text, c.text, submit) else append(run.text)
                    }
                }
            }
            BasicText(text, Modifier.padding(bottom = m.xs), style = type.small.copy(color = c.muted))
        }
        row["title"].text?.takeIf { kind != "agent" && !task }?.let { T(it, type.ui, tone, weight = FontWeight.SemiBold) }
        // Touch and hold starts the transcript's selection, which runs across rows (T05, A11e).
        if (notice) {
            Row(horizontalArrangement = Arrangement.spacedBy(m.s), verticalAlignment = Alignment.CenterVertically) {
                val icon = row["icon"].text ?: when (row["tone"].text) {
                    "error" -> "error"
                    "warning" -> "warning"
                    else -> "info"
                }
                ActivityIcon(icon, row["tone"].text)
                Body(row, kind, type.ui, tone)
            }
        } else {
            Body(row, kind, if (kind == "agent" || task) type.prose else type.ui, if (kind == "agent" || task) c.text else tone)
        }
        if (row["streaming"].flag()) DisableSelection { T("▌", type.prose, c.muted) }
        Details(row, state, submit)
        Attachments(row, submit)
        row["status"].text?.let { T(it, type.small, c.tone(row["tone"].text, c.muted)) }
        if (state.showStamp) DisableSelection {
            Row(verticalAlignment = Alignment.CenterVertically) {
                row["stamp"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(top = m.hair, end = m.xs)) }
                CopyMessage(row)
            }
        }
        Actions(row, submit, stacked = false)
    }
}

@Composable
private fun HandoffRow(row: JsonObject) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val rule = m.hair / 2
    Column(Modifier.fillMaxWidth().padding(vertical = m.s)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f).height(rule).background(c.rule))
            row["divider"].text?.let { T(it, LocalType.current.small, c.muted, modifier = Modifier.padding(horizontal = m.s)) }
            Box(Modifier.weight(1f).height(rule).background(c.rule))
        }
        Body(row, "handoff", LocalType.current.ui, c.muted)
    }
}

/**
 * Whether an activity row opens. A tool or agent call opens only when the controller offers its
 * toggle (unified-tool-presentation zero-redundancy): its parts, heading or pills alone may only repeat the row (a bare
 * **Success**, *Will tell* and the peer), so they do not make it tappable.
 */
internal fun activityCanExpand(row: JsonObject): Boolean {
    if (row["alwaysExpanded"].flag()) return false
    if (ActionItem.of(row["groupToggle"])?.enabled == true || ActionItem.of(row["activityToggle"])?.enabled == true) return true
    if (row["kind"].str == "tool" || row["kind"].str == "call") return false
    return row["pills"].objects.isNotEmpty() ||
        row["parts"].objects.any { it["kind"].str == "image" || it["text"].text != null } ||
        listOf("detail", "message", "result", "receipt", "heading").any { row[it].text != null }
}

/** A thought: the brain mark, then its words in muted prose; no title, nothing to open. */
@Composable
private fun ThoughtRow(row: JsonObject) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(m.controlRadius))
            .background(if (row["highlighted"].flag()) c.selected else Color.Transparent)
            .padding(start = if (row["foldRun"].text != null) m.xl else m.hair, top = m.xs, bottom = m.xs),
        horizontalArrangement = Arrangement.spacedBy(m.xs), verticalAlignment = Alignment.Top,
    ) {
        val line = with(androidx.compose.ui.platform.LocalDensity.current) { type.ui.lineHeight.toDp() }
        Box(Modifier.heightIn(min = line), contentAlignment = Alignment.Center) { ActivityIcon("brain", null) }
        Box(Modifier.weight(1f)) { Blocks(row["messageBlocks"], row["message"].str, type.ui, c.muted) }
    }
}

@Composable
private fun ActivityRow(row: JsonObject, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    if (row["thought"].flag()) {
        ThoughtRow(row)
        return
    }
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    val peers = row["pills"].objects
    val group = ActionItem.of(row["groupToggle"])
    val toggle = ActionItem.of(row["activityToggle"])
    val isGroup = group?.enabled == true
    val alwaysExpanded = row["alwaysExpanded"].flag()
    val canExpand = activityCanExpand(row)
    val open = if (isGroup) row["groupOpen"].flag() else
        row["activityOpen"].flag(state.expanded["activity"] ?: row["defaultExpanded"].flag())
    val stepLabel = if (canExpand && !isGroup) row["stepLabel"].text ?:
        (if (open) "Hide" else row["holds"].text ?: "Details") else null
    val menu = rowMenu(row)
    val title = buildAnnotatedString {
        row["lead"].text?.let { append(it) }
        peers.forEachIndexed { index, peer ->
            if (length > 0) append(if (index == 0) " " else ", ")
            appendPeerName(ActionItem.of(peer), peer["label"].str, c.text, submit)
        }
        row["after"].text?.let { if (length > 0) append(" "); append(it) }
        row["preview"].text?.let { if (length > 0) append(" "); append("“$it”") }
        row["tail"].text?.takeUnless { isGroup }?.let { if (length > 0) append(" · "); append(it) }
    }
    val toggleDetails = {
        when {
            group?.enabled == true -> submit(group, false)
            toggle?.enabled == true -> submit(toggle, false)
            canExpand -> state.expanded["activity"] = !open
        }
    }
    Column(Modifier.fillMaxWidth()) {
        DisableSelection {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(m.controlRadius))
                    .background(if (row["highlighted"].flag()) c.selected else Color.Transparent)
                    .then(menu.gesture(canExpand, stepLabel ?: if (open) "Collapse" else "Expand", toggleDetails))
                    .semantics {
                        val itemState = row["itemState"].text
                        val disclosure = if (canExpand) if (open) "Expanded" else "Collapsed" else null
                        val description = listOfNotNull(itemState, disclosure).joinToString(" · ")
                        if (description.isNotEmpty()) stateDescription = description
                    }
                    .heightIn(min = if (canExpand || menu.hasActions) m.activityTouch else m.activity)
                    .padding(start = if (row["foldRun"].text != null) m.xl else m.hair),
                horizontalArrangement = Arrangement.spacedBy(m.xs), verticalAlignment = Alignment.CenterVertically,
            ) {
                row["icon"].text?.let { ActivityIcon(it, row["tone"].text) }
                BasicText(title, Modifier.weight(1f, fill = row["kind"].str != "changes" && row["failures"].text == null), style = type.ui.copy(color = c.muted), maxLines = 1, overflow = TextOverflow.Ellipsis)
                // A script group's failures (P752), in the failed colour; never cut.
                row["failures"].text?.let { T("·", type.ui, c.muted); T(it, type.ui, c.failure) }
                if (row["failures"].text != null) Spacer(Modifier.weight(1f))
                row["added"].text?.let { T(it, type.small, c.gitAdded) }
                row["removed"].text?.let { T(it, type.small, c.gitDeleted) }
                (stepLabel ?: row["tail"].text?.takeIf { isGroup }?.let { "· $it" })?.let { label ->
                    val modifier = if (stepLabel == "Hide") Modifier.background(c.selected, RoundedCornerShape(3.dp))
                        .padding(horizontal = m.xs, vertical = 1.dp) else Modifier
                    T(label, type.small, c.muted, modifier)
                }
            }
        }
        row["groupError"].text?.let { T(it, type.small, c.muted, modifier = Modifier.padding(start = m.xl)) }
        if (alwaysExpanded || (canExpand && open && !isGroup)) {
            DetailSurface(Modifier.padding(start = if (row["foldRun"].text != null) m.xl else m.hair)) {
                row["heading"].text?.let { T(it, type.small, c.muted) }
                for (peer in peers) {
                    Pill(peer, submit)
                    peer["detail"].text?.let { T(it, type.small, c.muted) }
                }
                row["message"].text?.let { Blocks(row["messageBlocks"], it, type.prose, c.text) }
                row["receipt"].text?.let { T(it, type.small, c.muted) }
                row["tail"].text?.takeIf { it != row["receipt"].text }?.let { T(it, type.small, c.muted) }
                row["result"].text?.let { Blocks(row["resultBlocks"], it, type.prose, c.text) }
                ActionItem.of(row["restAction"])?.let { a ->
                    TextAction(a.label, a.enabled) { submit(a, false) }
                }
                Details(row, state, submit, activity = true)
            }
        }
        RawDetails(row)
        Actions(row, submit, stacked = false)
    }
    menu.Sheet(submit)
}

@Composable
private fun ActivityIcon(icon: String, tone: String?) {
    val c = LocalHird.current
    val ink = when (icon) {
        "failed", "error" -> c.failure
        "warning" -> c.warning
        else -> c.tone(tone, c.muted)
    }
    if (icon == "running") RunningSpinner(ink, size = LocalMetrics.current.icon) else DesignIcon(icon, ink)
}

@Composable
private fun DetailSurface(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    // The outer fill acts as a guide down the entire body, including its wrapped lines.
    Box(modifier.fillMaxWidth().padding(bottom = m.xs).background(c.rule).padding(start = m.hair)) {
        Column(Modifier.fillMaxWidth().background(c.input).padding(horizontal = m.s, vertical = m.xs),
            verticalArrangement = Arrangement.spacedBy(m.xs)) {
            content()
        }
    }
}

private fun AnnotatedString.Builder.appendPeerName(
    action: ActionItem?, name: String, ink: Color, submit: (ActionItem, Boolean) -> Unit,
) {
    if (action?.enabled == true && action.id.isNotEmpty()) {
        val style = SpanStyle(color = ink, textDecoration = TextDecoration.Underline)
        withLink(LinkAnnotation.Clickable(action.id, TextLinkStyles(style)) { submit(action, false) }) { append(name) }
    } else append(name)
}

/** Peer text and its optional identity, shared with references in Markdown. */
@Composable
fun Pill(p: JsonObject, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val suffix = p["suffix"].text ?: listOfNotNull(p["provider"].text, p["machine"].text)
        .joinToString(" · ").takeIf { it.isNotEmpty() }?.let { "· $it" }
    val text = buildAnnotatedString {
        appendPeerName(ActionItem.of(p), p["label"].str, c.text, submit)
        suffix?.let { append(" $it") }
    }
    BasicText(text, style = LocalType.current.ui.copy(color = c.muted))
}

private class RowMenu(
    val copy: String?,
    val raw: ActionItem?,
    val copyLabel: String,
    val show: Boolean,
    val setShow: (Boolean) -> Unit,
) {
    val hasActions get() = copy != null || raw != null

    fun gesture(canTap: Boolean, tapLabel: String? = null, onTap: () -> Unit): Modifier = when {
        hasActions -> Modifier.combinedClickable(
            onClickLabel = if (canTap) tapLabel else "Show actions",
            onClick = if (canTap) onTap else ({ setShow(true) }),
            onLongClickLabel = "Show actions",
            onLongClick = { setShow(true) },
        )
        canTap -> Modifier.clickable(onClickLabel = tapLabel, onClick = onTap)
        else -> Modifier
    }

    @Composable
    fun Sheet(submit: (ActionItem, Boolean) -> Unit) {
        if (!show || !hasActions) return
        val clipboard = LocalClipboardManager.current
        val copyAction = copy?.let { ActionItem("copy", copyLabel, true, null, false, null, emptyList(), false) }
        ActionSheet(null, listOfNotNull(copyAction, raw), onDismiss = { setShow(false) }) { action ->
            if (action == copyAction) clipboard.setText(AnnotatedString(copy.orEmpty()))
            else submit(action, false)
        }
    }
}

@Composable
private fun rowMenu(row: JsonObject): RowMenu {
    var show by remember(row["id"]) { mutableStateOf(false) }
    val raw = ActionItem.list(row["rawTool"]["menu"]).firstOrNull()
    val copy = row["copyText"].text ?: row["lead"].text
    return RowMenu(copy, raw, LocalContext.current.getString(android.R.string.copy), show) { show = it }
}

@Composable
private fun RawDetails(row: JsonObject) {
    val raw = row["rawTool"]
    if (!raw["open"].flag()) return
    val c = LocalHird.current
    val type = LocalType.current
    DetailSurface {
        for (part in raw["parts"].objects) {
            part["label"].text?.let { T(it, type.small, c.muted) }
            val text = part["text"].str
            CodeBlock(text, text, null)
        }
        raw["truncation"].text?.let { T(it, type.small, c.muted) }
    }
}

/** `detail`/`detailBlocks` and the row's parts, as `UpdateDetails`/`UpdatePart`. */
@Composable
internal fun Details(row: JsonObject, state: RowState, submit: (ActionItem, Boolean) -> Unit, activity: Boolean = false) {
    val c = LocalHird.current
    val type = LocalType.current
    val detail = row["detail"].text
    if (detail == null && row["parts"].list.isEmpty()) return
    val label = row["disclosure"]["closed"].text ?: row["disclosureLabel"].text ?:
        "Details".takeIf { !activity && detail != null && row["kind"].str in setOf("file", "mesh") }
    val body: @Composable () -> Unit = {
        if (detail != null) Blocks(row["detailBlocks"], detail, type.ui, c.muted)
        Parts(row["parts"].objects, row["kind"].str == "user", state, submit)
    }
    if (label == null) body() else Disclosure(label, row["disclosure"]["open"].text ?: "Hide",
        state, "details", row["expanded"].flag(), body)
}

@Composable
private fun Parts(parts: List<JsonObject>, user: Boolean, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    for ((i, part) in parts.withIndex()) {
        val kind = part["kind"].str
        val pid = part["id"].text ?: i.toString()
        val text = part["text"].str
        val label = part["disclosure"]["closed"].text ?: part["label"].text ?: when (kind) {
            "pasted" -> "Pasted text"
            "detail" -> "Details"
            "code" -> part["language"].text
            else -> null
        }
        val color = c.tone(part["tone"].text, if (kind == "detail") c.muted else c.text)
        Spacer(Modifier.height(m.xs))
        if (kind == "image") {
            ImagePart(part) { a -> submit(a, false) }
            continue
        }
        val show: @Composable () -> Unit = {
            when (kind) {
                "code", "diff" -> CodeBlock(part["blocks"]["copyText"].text ?: text, text, part["language"].text, kind == "diff", lineNumbers = kind == "code")
                "command" -> T(text, type.mono, color)
                "markdown", "pasted" -> Blocks(part["blocks"], text, if (user) type.prose else type.ui, color)
                else -> T(text, type.ui, color)
            }
        }
        if (label == null || kind == "text" || kind == "markdown" || kind == "command") {
            show()
            if (label != null && kind == "command") T(label, type.small, c.muted)
        } else {
            val openLabel = part["disclosure"]["open"].text ?: if (kind == "pasted") "Hide pasted text" else "Hide"
            Disclosure(label, openLabel, state, "part:$pid", part["expanded"].flag(kind == "code")) {
                if (kind == "pasted") DetailSurface {
                    show()
                    val clipboard = LocalClipboardManager.current
                    val copyLabel = LocalContext.current.getString(android.R.string.copy)
                    TextAction(copyLabel, style = type.small) { clipboard.setText(AnnotatedString(text)) }
                } else show()
            }
        }
    }
}

@Composable
private fun Disclosure(closed: String, expanded: String, state: RowState, key: String, default: Boolean, content: @Composable () -> Unit) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val open = state.expanded[key] ?: default
    DisableSelection {
        Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(m.controlRadius)).clickable { state.expanded[key] = !open }
            .heightIn(min = if (m.compact) m.activity else m.touch).padding(vertical = m.xs), verticalAlignment = Alignment.CenterVertically) {
            T(if (open) expanded else closed, LocalType.current.ui, c.muted)
        }
    }
    if (open) content()
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Attachments(row: JsonObject, submit: (ActionItem, Boolean) -> Unit) {
    val list = row["attachments"].objects.filter { it["label"].text != null }
    if (list.isEmpty()) return
    val c = LocalHird.current
    val m = LocalMetrics.current
    DisableSelection { FlowRow(Modifier.padding(top = m.xs), horizontalArrangement = Arrangement.spacedBy(m.xs), verticalArrangement = Arrangement.spacedBy(m.xs)) {
        for (a in list) {
            val missing = a["missing"].flag()
            val action = ActionItem.of(a["action"])
            val label = a["label"].str.substringAfterLast('/') + if (missing) " · no longer on the target" else ""
            Row(Modifier.clip(RoundedCornerShape(m.controlRadius)).background(c.raised)
                .clickable(enabled = action?.enabled == true) { action?.let { submit(it, false) } }
                .heightIn(min = if (action?.enabled == true) m.touch else m.activity)
                .padding(horizontal = m.s, vertical = m.xs), verticalAlignment = Alignment.CenterVertically) {
                DesignIcon(if (a["image"].flag()) "image" else "file", c.muted)
                Spacer(Modifier.width(m.s))
                T(label, LocalType.current.mono, if (missing) c.muted else c.text, maxLines = 1)
            }
        }
    } }
}

private val MultilinePassword = VisualTransformation { input ->
    val masked = androidx.compose.ui.text.AnnotatedString(buildString(input.length) {
        for (character in input.text) append(if (character == '\n') character else '•')
    })
    androidx.compose.ui.text.input.TransformedText(masked, androidx.compose.ui.text.input.OffsetMapping.Identity)
}

@Composable
fun InputField(value: String, onChange: (String) -> Unit, secret: Boolean = false, number: Boolean = false, multiline: Boolean = false) {
    val c = LocalHird.current
    val lines = if (multiline) 3 else 1
    BasicTextField(
        value, onChange, singleLine = !multiline, minLines = lines, maxLines = lines,
        textStyle = LocalType.current.ui.copy(color = c.text, fontSize = 15.sp), cursorBrush = SolidColor(c.text),
        visualTransformation = if (secret) MultilinePassword else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(
            keyboardType = when { secret -> KeyboardType.Password; number -> KeyboardType.Number; else -> KeyboardType.Text },
            imeAction = if (multiline) ImeAction.None else ImeAction.Default,
        ),
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp).clip(RoundedCornerShape(6.dp)).background(c.input).padding(horizontal = 10.dp, vertical = 10.dp),
    )
}

/** The offered decisions. On a card they stack full width, the primary one filled. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Actions(row: JsonObject, submit: (ActionItem, Boolean) -> Unit, stacked: Boolean) {
    ActionButtons(ActionItem.list(row["actions"]), submit, stacked)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ActionButtons(actions: List<ActionItem>, submit: (ActionItem, Boolean) -> Unit, stacked: Boolean) {
    if (actions.isEmpty()) return
    var menu by remember { mutableStateOf<ActionItem?>(null) }
    val click: (ActionItem) -> Unit = { a -> if (a.children.isNotEmpty()) menu = a else submit(a, true) }
    // Buttons are not text: a selection across rows leaves them out (T05).
    DisableSelection { if (stacked) {
        Column(Modifier.fillMaxWidth().padding(top = 6.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            for (a in actions) {
                if (a.primary) PrimaryButton(a.label, a.enabled, Modifier.fillMaxWidth()) { click(a) }
                else TextAction(a.label, a.enabled, modifier = Modifier.fillMaxWidth()) { click(a) }
                a.detail?.takeIf { !a.enabled }?.let { T(it, LocalType.current.small, LocalHird.current.muted, modifier = Modifier.align(Alignment.CenterHorizontally)) }
            }
        }
    } else {
        FlowRow(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            for (a in actions) {
                if (a.primary) PrimaryButton(a.label, a.enabled) { click(a) }
                else TextAction(a.label, a.enabled, style = LocalType.current.ui) { click(a) }
            }
        }
    } }
    menu?.let { m -> ActionSheet(m.label, m.children, { menu = null }) { submit(it, true) } }
}

/**
 * A `!command` the user ran (P346): full width on the canvas, the command
 * in mono with its status badge and Stop, the output on a code surface folded to `shown`.
 */
@Composable
private fun ShellRow(row: JsonObject, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val running = row["running"].flag()
    val ok = row["ok"].let { if (it is kotlinx.serialization.json.JsonPrimitive && !it.isString && it !is kotlinx.serialization.json.JsonNull) it.flag() else null }
    val badge = if (running) "running" else row["badge"].text
    val menu = rowMenu(row)
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
        val source = row["sentFrom"].text
        Row(menu.gesture(source != null) { state.showStamp = !state.showStamp }.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            T(">_", type.mono, c["HirdShell"])
            Spacer(Modifier.width(8.dp))
            T(row["command"].str, type.mono.copy(fontSize = 14.sp), modifier = Modifier.weight(1f), maxLines = 2)
            badge?.let { T(it, type.small, when { running -> c.muted; ok == false -> c.failure; ok == true -> c.success; else -> c.muted }) }
            ActionItem.of(row["stop"])?.let { a -> TextAction(a.label, a.enabled, style = type.small) { submit(a, false) } }
        }
        if (state.showStamp) source?.let { T(it, type.small, c.muted) }
        row["cwd"].text?.let { T(it, type.small, c.muted) }
        val all = row["output"].str
        val folded = row["shown"].text
        val open = state.expanded["shell:open"] ?: false
        val text = if (folded != null && !open) folded else all
        if (text.isNotEmpty()) {
            Spacer(Modifier.height(4.dp))
            CodeBlock(all, text.trimEnd('\n'), null)
        }
        row["showAll"].text?.let { label -> TextAction(if (open) "Show less" else label, style = type.small) { state.expanded["shell:open"] = !open } }
        if (row["truncated"].flag()) T("The output was cut; the full log is on the target.", type.small, c.muted)
        row["status"].text?.let { T(it, type.small, c.tone(row["tone"].text, c.muted)) }
        RawDetails(row)
        Actions(row, submit, stacked = false)
    }
    menu.Sheet(submit)
}

/** **Copy message** beside a message's time (T05): its whole text. */
@Composable
private fun CopyMessage(row: JsonObject) {
    val text = dev.hird.android.ui.transcript.copyMessage(row) ?: return
    val clipboard = androidx.compose.ui.platform.LocalClipboardManager.current
    TextAction("Copy message", style = LocalType.current.small, color = LocalHird.current.muted) { clipboard.setText(androidx.compose.ui.text.AnnotatedString(text)) }
}
