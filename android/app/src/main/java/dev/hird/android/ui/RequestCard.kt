package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import dev.hird.android.core.double
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.objects
import dev.hird.android.core.obj
import dev.hird.android.core.scalar
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** Shared request surface for both thread cards and the same cards reached through Needs you. */
@Composable
internal fun CardRow(row: JsonObject, threadId: String, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    val kind = row["kind"].str
    if (kind == "budget") {
        val caption = listOfNotNull(row["text"].text?.takeIf(String::isNotBlank), row["status"].text)
            .joinToString("\n")
        NoticeBanner(row["title"].str, Modifier.padding(vertical = m.s), tone = row["tone"].text,
            caption = caption, actions = ActionItem.list(row["actions"])) { submit(it, true) }
        return
    }
    val workflow = kind == "workflow"
    val approval = row["approval"].obj
    val questions = row["questions"].list
    val pending = row["pending"].flag()
    val questionReadOnly = kind == "question" && pending && !row["actionable"].flag(true)
    val unsupported = kind == "question" && pending && !questionReadOnly
        && (questions.isEmpty() || questions.any { !supportsRequestQuestion(it) })
    val approvalFocus = LocalCommanderApprovalFocus.current
    val focusedCard = row["actionId"].text
        ?.takeIf { kind == "approval" && pending && row["actionable"].flag(true) }
        ?.let { FocusedApproval(threadId, it) }
    val focusModifier = if (approvalFocus != null && focusedCard != null) {
        DisposableEffect(approvalFocus, focusedCard) {
            onDispose { approvalFocus.update(focusedCard, false) }
        }
        Modifier.onFocusChanged { approvalFocus.update(focusedCard, it.hasFocus) }.focusGroup()
    } else Modifier
    val tone = approval["edge"].text ?: row["tone"].text
    val edge = if (workflow || kind == "artifact") c.rule else c.tone(tone, c.rule)
    Row(Modifier.fillMaxWidth().padding(vertical = m.s).clip(RoundedCornerShape(m.cardRadius))
        .background(c.raised).height(IntrinsicSize.Min).then(focusModifier)) {
        Box(Modifier.width(m.hair).fillMaxHeight().background(edge))
        Column(
            Modifier.weight(1f).padding(horizontal = m.cardPadX, vertical = m.cardPadY),
            verticalArrangement = Arrangement.spacedBy(m.xs),
        ) {
            // A worker's request mirrored here (P354): who asked and how to open the original.
            row["taskPeer"].obj()?.let { peer ->
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(m.s)) {
                    T(peer["heading"].str, type.small, c.muted, modifier = Modifier.weight(1f))
                    ActionItem.of(peer)?.takeIf { it.label.isNotBlank() }?.let { action ->
                        CardAction(action.label, action.enabled) { submit(action, false) }
                    }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(m.s)) {
                val icon = if (approval != null && !pending) {
                    row["statusIcon"].text ?: approval["icon"].text ?: "info"
                } else approval["icon"].text ?: row["icon"].text ?: requestIcon(kind)
                icon?.let { DesignIcon(it, if (pending) c.muted else c.tone(tone, c.muted)) }
                T(approval["title"].text ?: row["title"].str, type.rowTitle, modifier = Modifier.weight(1f))
                row["publishedAt"].text?.let { T(it, type.small, c.muted) }
            }
            row["mermaidSource"].text?.let { MermaidBlock(it) }
            if (approval != null) {
                ApprovalDetails(approval, state, pending)
            } else if (row["text"].text?.isNotEmpty() == true) {
                Body(row, kind, type.prose)
            }
            if (workflow) {
                T(row["workflowState"].str, type.small, c.muted)
                for (phase in row["phases"].objects) {
                    T(phase["label"].str, type.small, weight = FontWeight.Bold, modifier = Modifier.padding(top = m.xs))
                    for (agent in phase["agents"].objects) {
                        T("${agent["label"].str} · ${agent["summary"].str}", type.small)
                    }
                }
                row["result"].text?.let { T(it, type.small) }
            }
            Details(row, state, submit)
            Attachments(row, submit)
            if (unsupported || questionReadOnly) {
                if (questions.none { it["text"].text != null }) {
                    row["fallback"]["summary"].text?.takeUnless { it == row["title"].text }?.let { T(it, type.prose) }
                }
                for (question in questions) {
                    question["header"].text?.let { T(it, type.ui, c.muted) }
                    question["text"].text?.let { T(it, type.prose) }
                    for (option in question["options"].list) {
                        optionLabel(option)?.let { T(it, type.ui) }
                        option["detail"].text?.let { T(it, type.small, c.muted) }
                    }
                }
                if (unsupported) T(row["answerElsewhere"].text ?: AnswerElsewhere, type.small, c.muted)
            } else DisableSelection { Questions(row, state); Fields(row, state) }
            row["dialog"].obj()?.let { d ->
                DialogLayout(d, state.dialog, { action -> submit(localNoticeAction(action, action), false) }) { id ->
                    submit(localNoticeAction("dialog:$id", id), true)
                }
            }
            // Approval outcomes already show their status as the title and their details below it.
            if (approval == null || pending && row["tone"].text == "warning") {
                row["status"].text?.let { status ->
                    NoticeLine(if (approval == null) status else status.substringBefore('\n'), row["tone"].text,
                        icon = row["statusIcon"].text)
                }
            }
            row["dismissalConfirmation"].text?.let { T(it, type.ui) }
            val actions = questionActions(ActionItem.list(row["actions"]), row, state, unsupported)
            if (workflow || kind == "artifact") ActionButtons(actions, submit, stacked = false)
            else RequestActions(actions) { submit(it, true) }
        }
    }
}

private const val AnswerElsewhere = "Answer this request in the harness or in a compatible HIRD client."

internal fun supportsRequestQuestion(question: JsonElement): Boolean {
    val options = question["options"]
    return !question["id"].text.isNullOrBlank() && !question["text"].text.isNullOrBlank()
        && (options == null || options is JsonArray && options.all { optionLabel(it) != null })
}

internal fun questionActions(
    actions: List<ActionItem>, row: JsonObject, state: RowState, unsupported: Boolean = false,
): List<ActionItem> {
    if (actions.none { it.id == "answerQuestions" && it.enabled }) return actions
    val reason = if (unsupported) row["answerElsewhere"].text ?: AnswerElsewhere else
        row["questions"].objects.firstNotNullOfOrNull { question ->
            val id = question["id"].text ?: return@firstNotNullOfOrNull "Complete the request before submitting it."
            val options = question["options"].list
            val selected = state.selected[id].orEmpty()
            val validChoice = options.any { option ->
                option["enabled"].flag(true) && (option["id"].text ?: optionLabel(option)) in selected
            }
            val validText = (question["allowOther"].flag() || options.isEmpty()) && !state.other[id].isNullOrBlank()
            if (validChoice || validText) null
            else question["missingAnswer"].text ?: "Complete the request before submitting it."
        }
    return if (reason == null) actions else actions.map {
        if (it.id == "answerQuestions" && it.enabled) it.copy(enabled = false, detail = reason) else it
    }
}

private fun optionLabel(option: JsonElement): String? = option["label"].text ?: option.text

private fun requestIcon(kind: String): String? = when (kind) {
    "approval" -> "terminal"
    "question" -> "question"
    "permission" -> "shield"
    "scheduleProposal" -> "clock"
    "form", "dialog" -> "comment"
    else -> null
}

@Composable
private fun ApprovalDetails(approval: JsonObject, state: RowState, pending: Boolean) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    for (line in approval["lines"].objects) {
        when (line["kind"].str) {
            "command" -> ApprovalCommand(line, state)
            "warning" -> line["text"].text?.let { NoticeLine(it, "warning") }
            "metadata" -> {
                val folder = line["folder"].text
                val actor = line["actor"].text
                Row(horizontalArrangement = Arrangement.spacedBy(m.s)) {
                    if (folder != null) DesignIcon("folder", c.muted, size = m.m)
                    T(listOfNotNull(folder, actor).joinToString(" "), type.small, c.muted)
                }
            }
            "note" -> line["text"].text?.let { T(it, if (pending) type.ui else type.small, c.muted) }
            else -> {
                line["label"].text?.let { T(it, type.small, c.muted) }
                line["text"].text?.let { T(it, if (line["kind"].str == "explanation") type.prose else type.ui) }
            }
        }
    }
    approval["place"].text?.let { T(it, type.small, c.muted) }
}

internal data class ApprovalExcerpt(val preview: String, val showAll: String, val showFewer: String) {
    companion object {
        fun read(line: JsonElement?): ApprovalExcerpt? {
            val preview = line["fold"]["preview"].text ?: return null
            val all = line["fold"]["all"].text?.takeIf(String::isNotBlank) ?: return null
            val fewer = line["fold"]["fewer"].text?.takeIf(String::isNotBlank) ?: return null
            return ApprovalExcerpt(preview, all, fewer)
        }
    }
}

@Composable
private fun ApprovalCommand(line: JsonObject, state: RowState) {
    val command = line["text"].text ?: return
    val m = LocalMetrics.current
    val c = LocalHird.current
    val excerpt = remember(line) { ApprovalExcerpt.read(line) }
    val key = "approvalCommand"
    val open = state.expanded[key] == true
    val clipboard = LocalClipboardManager.current
    var copied by remember(command) { mutableStateOf(false) }
    val copiedMillis = ((line["copiedSeconds"].double ?: 1.5) * 1000).toLong()
    LaunchedEffect(copied) {
        if (copied) { delay(copiedMillis); copied = false }
    }
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(m.controlRadius)).background(c.input)
        .padding(start = m.m, end = m.m, top = m.s)) {
        T(if (open) command else excerpt?.preview ?: command, LocalType.current.mono,
            modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()))
        DisableSelection {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
                excerpt?.let {
                    CardAction(if (open) it.showFewer else it.showAll, true, Modifier.weight(1f)) {
                        state.expanded[key] = !open
                    }
                }
                val copy = line["copy"].text ?: "Copy"
                CardAction(if (copied) line["copied"].text ?: "Copied" else copy, true) {
                    clipboard.setText(AnnotatedString(command))
                    copied = true
                }
            }
        }
    }
}

@Composable
private fun RequestActions(actions: List<ActionItem>, onAction: (ActionItem) -> Unit) {
    if (actions.isEmpty()) return
    val c = LocalHird.current
    val m = LocalMetrics.current
    var menu by remember { mutableStateOf<ActionItem?>(null) }
    val primary = actions.firstOrNull { it.primary && !it.separator }
    DisableSelection {
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(m.hair)) {
            for (action in listOfNotNull(primary) + actions.filter { it !== primary && !it.separator }) {
                CardAction(action.label, action.enabled, primary = action === primary, fullWidth = true) {
                    if (action.children.isNotEmpty()) menu = action else onAction(action)
                }
                action.detail?.let { T(it, LocalType.current.small, c.muted, modifier = Modifier.align(Alignment.CenterHorizontally)) }
            }
        }
    }
    menu?.let { ActionSheet(it.label, it.children, { menu = null }, onPick = onAction) }
}

@Composable
internal fun Questions(row: JsonObject, state: RowState) {
    val c = LocalHird.current
    val type = LocalType.current
    val m = LocalMetrics.current
    for (q in row["questions"].objects) {
        val qid = q["id"].text ?: continue
        q["header"].text?.let { T(it, type.ui, c.muted, modifier = Modifier.padding(top = m.s)) }
        T(q["text"].str, type.prose, modifier = Modifier.padding(vertical = m.xs))
        val multi = q["multiSelect"].flag()
        val options = q["options"].list
        Column(if (multi) Modifier else Modifier.selectableGroup()) {
            for (option in options) {
                val label = optionLabel(option) ?: continue
                val oid = option["id"].text ?: label
                val enabled = option["enabled"].flag(true)
                val selected = state.selected[qid].orEmpty()
                val checked = oid in selected
                val pick = if (multi) {
                    Modifier.toggleable(checked, enabled = enabled, role = Role.Checkbox) {
                        state.selected[qid] = if (it) selected + oid else selected - oid
                    }
                } else Modifier.selectable(checked, enabled = enabled, role = Role.RadioButton) {
                    state.selected[qid] = setOf(oid)
                }
                val ink = if (enabled) c.text else c.unavailable
                val checkSize = m.dp("control", "check", 16f)
                Row(Modifier.fillMaxWidth().heightIn(min = m.touch).clip(RoundedCornerShape(m.controlRadius))
                    .then(pick).padding(vertical = m.xs),
                    horizontalArrangement = Arrangement.spacedBy(m.s), verticalAlignment = Alignment.CenterVertically) {
                    val shape = RoundedCornerShape(m.dp("control", "checkRadius", 4f))
                    val box = if (multi) Modifier.border(m.hair / 2, if (checked) ink else c.muted, shape) else Modifier
                    Box(Modifier.size(checkSize).then(box), contentAlignment = Alignment.Center) {
                        if (checked) DesignIcon("check", ink, size = checkSize)
                    }
                    Column { T(label, color = ink); option["detail"].text?.let { T(it, type.small, c.muted) } }
                }
            }
        }
        if (q["allowOther"].flag() || options.isEmpty()) {
            val label = q["answerLabel"].text ?: if (options.isEmpty()) "Your answer…" else "Something else…"
            RequestAnswer(label, state.other[qid].orEmpty(), q["secret"].flag()) { state.other[qid] = it }
        }
    }
}

private val SecretAnswer = VisualTransformation { input ->
    val masked = AnnotatedString(buildString(input.length) {
        for (character in input.text) append(if (character == '\n') character else '•')
    })
    TransformedText(masked, OffsetMapping.Identity)
}

@Composable
private fun RequestAnswer(label: String, value: String, secret: Boolean, onChange: (String) -> Unit) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val type = LocalType.current
    BasicTextField(
        value, onChange, singleLine = false, minLines = 1,
        maxLines = m.number("control", "questionAnswerMaxRows", 5f).toInt(),
        textStyle = type.ui.copy(color = c.text), cursorBrush = SolidColor(c.text),
        visualTransformation = if (secret) SecretAnswer else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(keyboardType = if (secret) KeyboardType.Password else KeyboardType.Text,
            imeAction = ImeAction.None),
        modifier = Modifier.fillMaxWidth().padding(vertical = m.xs).semantics { contentDescription = label },
        decorationBox = { editor ->
            Box(Modifier.fillMaxWidth().heightIn(min = m.touch), contentAlignment = Alignment.CenterStart) {
                Box(Modifier.fillMaxWidth().heightIn(min = m.control)
                    .clip(RoundedCornerShape(m.controlRadius)).background(c.input)
                    .padding(horizontal = m.dp("control", "inputPadX", 12f),
                        vertical = if (m.compact) m.m else m.dp("control", "inputPadY", 6f)),
                    contentAlignment = Alignment.CenterStart) {
                    if (value.isEmpty()) T(label, type.ui, c.muted)
                    editor()
                }
            }
        },
    )
}

@Composable
internal fun Fields(row: JsonObject, state: RowState) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val all = row["fields"].objects
    if (all.isEmpty()) return
    // Numbers side by side (a budget); text fields and toggles below them (a clone's folder,
    // cross-machine-projects).
    val numbers = all.filter { it["type"].text == null || it["type"].text == "number" }
    if (numbers.isNotEmpty()) Row(Modifier.padding(top = m.s), horizontalArrangement = Arrangement.spacedBy(m.l)) {
        for (f in numbers) {
            val fid = f["id"].text ?: continue
            Column(Modifier.weight(1f)) {
                T(f["label"].str, LocalType.current.small, c.muted)
                InputField(state.fields[fid] ?: f["value"].scalar ?: "", { state.fields[fid] = it.filter { ch -> ch.isDigit() } }, number = true)
            }
        }
    }
    for (f in all) {
        val fid = f["id"].text ?: continue
        when (f["type"].text) {
            "text" -> Column(Modifier.padding(top = m.s)) {
                T(f["label"].str, LocalType.current.small, c.muted)
                InputField(state.fields[fid] ?: f["value"].scalar ?: "", { state.fields[fid] = it })
            }
            "toggle" -> {
                val on = (state.fields[fid] ?: f["value"].scalar) == "true"
                Choice(f["label"].str, f["detail"].text, on, multi = true, enabled = true) { state.fields[fid] = (!on).toString() }
            }
        }
    }
}
