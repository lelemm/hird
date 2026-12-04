package dev.yaac.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.list
import dev.yaac.android.core.objects
import dev.yaac.android.core.obj
import dev.yaac.android.core.scalar
import dev.yaac.android.core.str
import dev.yaac.android.core.text
import kotlinx.serialization.json.JsonObject

/** A request card: the faint fill and the 3 dp amber edge; its offered decisions stacked. */
@Composable
internal fun CardRow(row: JsonObject, state: RowState, submit: (ActionItem, Boolean) -> Unit) {
    val c = LocalYaac.current
    val type = LocalType.current
    val workflow = row["kind"].str == "workflow"
    val questions = row["questions"].list
    val unsupportedQuestions = row["kind"].str == "question" && row["pending"].flag()
        && questions.any { it["id"].text == null || it["text"].text == null }
    val edge = if (workflow || row["kind"].str == "artifact") c.rule else c.tone(row["tone"].text, c.warning)
    Row(Modifier.fillMaxWidth().padding(vertical = 8.dp).clip(RoundedCornerShape(6.dp)).background(c.card).height(IntrinsicSize.Min)) {
        Box(Modifier.width(3.dp).fillMaxHeight().background(edge))
        Column(Modifier.weight(1f).padding(horizontal = if (workflow) 10.dp else 14.dp, vertical = if (workflow) 8.dp else 12.dp)) {
            // A worker's request mirrored here (P354): who asked, and Go to the original.
            row["taskPeer"].obj()?.let { peer ->
                Row(Modifier.padding(bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    T(peer["heading"].str, type.small, c.muted, modifier = Modifier.weight(1f), maxLines = 2)
                    ActionItem.of(peer)?.takeIf { it.enabled }?.let { a -> TextAction(a.label, style = type.small) { submit(a, false) } }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                T(row["title"].str, type.title.copy(fontSize = 18.sp), modifier = Modifier.weight(1f))
                row["publishedAt"].text?.let { T(it, type.small, c.muted) }
            }
            row["mermaidSource"].text?.let { Spacer(Modifier.height(6.dp)); MermaidBlock(it) }
            row["text"].text?.let { text ->
                Spacer(Modifier.height(6.dp))
                val lines = text.split('\n', limit = 2)
                // The first line of an approval's explanation is its label (P357), drawn muted.
                if (lines.size == 2 && row["kind"].str == "approval" && row["markdown"].flag().not()) {
                    T(lines[0], type.ui.copy(fontSize = 15.sp), c.muted); T(lines[1], type.ui.copy(fontSize = 15.sp))
                } else Body(row, row["kind"].str, type.ui.copy(fontSize = 15.sp))
            }
            if (workflow) {
                T(row["workflowState"].str, type.small, c.muted, modifier = Modifier.padding(top = 3.dp))
                for (phase in row["phases"].objects) {
                    T(phase["label"].str, type.small, weight = FontWeight.SemiBold, modifier = Modifier.padding(top = 5.dp))
                    for (agent in phase["agents"].objects) {
                        T("${agent["label"].str} · ${agent["summary"].str}", type.small)
                    }
                }
                row["result"].text?.let { T(it, type.small, modifier = Modifier.padding(top = 6.dp)) }
            }
            Details(row, state, submit)
            Attachments(row, submit)
            if (unsupportedQuestions) {
                for (question in questions) question["text"].text?.let { T(it) }
                T("Answer this request in the harness or in a compatible YAAC client.", type.small, c.muted)
            } else DisableSelection { Questions(row, state); Fields(row, state) }
            row["dialog"].obj()?.let { d ->
                Spacer(Modifier.height(4.dp))
                DialogLayout(d, state.dialog) { id -> submit(ActionItem("dialog:$id", id, true, null, false, null, emptyList(), false), true) }
            }
            row["status"].text?.let { Spacer(Modifier.height(6.dp)); T(it, type.small, c.tone(row["tone"].text, c.muted)) }
            Spacer(Modifier.height(4.dp))
            // Decisions on a request stack full width; an artifact's actions share one row.
            val actions = ActionItem.list(row["actions"]).map { action ->
                if (unsupportedQuestions && action.id == "answerQuestions") action.copy(enabled = false) else action
            }
            ActionButtons(actions, submit, stacked = !workflow && row["kind"].str != "artifact")
        }
    }
}

@Composable
internal fun Questions(row: JsonObject, state: RowState) {
    val c = LocalYaac.current
    val type = LocalType.current
    for (q in row["questions"].objects) {
        val qid = q["id"].text ?: continue
        q["header"].text?.let { T(it, type.ui, c.muted, weight = FontWeight.SemiBold, modifier = Modifier.padding(top = 6.dp)) }
        T(q["text"].str, type.ui.copy(fontSize = 15.sp), modifier = Modifier.padding(top = 3.dp, bottom = 4.dp))
        val multi = q["multiSelect"].flag()
        val options = q["options"].list
        for (o in options) {
            val label = o["label"].text ?: o.text ?: continue
            val oid = o["id"].text ?: label
            val enabled = o["enabled"].flag(true)
            val checked = oid in state.selected[qid].orEmpty()
            Row(Modifier.fillMaxWidth().clickable(enabled = enabled) {
                val cur = state.selected[qid].orEmpty()
                state.selected[qid] = if (multi) (if (checked) cur - oid else cur + oid) else setOf(oid)
            }.heightIn(min = 40.dp).alpha(if (enabled) 1f else 0.5f), verticalAlignment = Alignment.CenterVertically) {
                val shape = RoundedCornerShape(if (multi) 4.dp else 10.dp)
                Box(Modifier.size(20.dp).clip(shape).border(1.5.dp, if (checked) c.text else c.muted, shape), contentAlignment = Alignment.Center) {
                    if (checked) Box(Modifier.size(10.dp).clip(RoundedCornerShape(if (multi) 2.dp else 5.dp)).background(c.text))
                }
                Spacer(Modifier.width(10.dp))
                Column { T(label); o["detail"].text?.let { T(it, type.small, c.muted) } }
            }
        }
        if (q["allowOther"].flag() || options.isEmpty()) {
            T(if (options.isEmpty()) "Your answer" else "Something else", type.small, c.muted, modifier = Modifier.padding(top = 4.dp))
            InputField(state.other[qid] ?: "", { state.other[qid] = it }, secret = q["secret"].flag(), multiline = true)
        }
    }
}

@Composable
internal fun Fields(row: JsonObject, state: RowState) {
    val c = LocalYaac.current
    val fields = row["fields"].objects
    if (fields.isEmpty()) return
    Row(Modifier.padding(top = 6.dp), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        for (f in fields) {
            val fid = f["id"].text ?: continue
            Column(Modifier.weight(1f)) {
                T(f["label"].str, LocalType.current.small, c.muted)
                InputField(state.fields[fid] ?: f["value"].scalar ?: "", { state.fields[fid] = it.filter { ch -> ch.isDigit() } }, number = true)
            }
        }
    }
}

