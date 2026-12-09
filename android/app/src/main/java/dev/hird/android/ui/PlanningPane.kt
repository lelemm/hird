package dev.hird.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.objects
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
internal fun PlanningPane(plan: JsonElement?, send: (String, Any?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val revision = plan["revision"].int
    val revisions = plan["revisions"].objects.sortedByDescending { it["revision"].int ?: 0 }
    val raw = plan["raw"].flag()
    val markdown = plan["markdown"].text
    val diff = plan["diff"].flag()
    val diffBase = plan["diffBase"].int
    val diffText = plan["diffText"].text
    val bases = revisions.mapNotNull { it["revision"].int }.filter { revision != null && it < revision }
    val mono = type.small.copy(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace)
    var basesOpen by remember(revision) { mutableStateOf(false) }
    var versions by remember(revision) { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().padding(horizontal = metrics.m)) {
        androidx.compose.foundation.layout.FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
            Box {
                TextAction(revision?.let { "Revision $it ▾" } ?: "Plan versions", enabled = revisions.isNotEmpty()) { versions = true }
                DropdownMenu(versions, { versions = false }, containerColor = c.raised) {
                    for (row in revisions) {
                        val v = row["revision"].int ?: continue
                        val label = "Revision $v" + if (v == revision) " · selected" else ""
                        DropdownMenuItem(text = { T(label, type.ui) },
                            onClick = { versions = false; send("planning.select", mapOf("revision" to v)) })
                    }
                }
            }
            TextAction("Markdown", color = if (!raw && !diff) c.accent else c.text) {
                send("planning.raw", mapOf("raw" to false))
            }
            TextAction("Raw", enabled = markdown != null, color = if (raw && !diff) c.accent else c.text) {
                send("planning.raw", mapOf("raw" to true))
            }
            TextAction("Diff", enabled = bases.isNotEmpty(), color = if (diff) c.accent else c.text) {
                send("planning.diff", mapOf("enabled" to true))
            }
        }
        if (diff && bases.isNotEmpty()) {
            Box {
                TextAction("Compare against revision " + (diffBase ?: bases.first()) + " ▾") { basesOpen = true }
                DropdownMenu(basesOpen, { basesOpen = false }, containerColor = c.raised) {
                    for (v in bases) DropdownMenuItem(text = { T("Revision $v", type.ui) },
                        onClick = { basesOpen = false; send("planning.diffBase", mapOf("revision" to v)) })
                }
            }
        }
        val status = revisions.firstOrNull { it["revision"].int == revision }?.get("status").text
        val note = when (status) {
            "waitingForParent" -> "Waiting for the parent agent"
            "approved" -> "Approved"
            "changesRequested" -> "Changes requested"
            "expired" -> "The original plan request expired"
            "cancelled" -> "Planning was stopped"
            "unknown" -> "The outcome could not be confirmed"
            else -> if (revision != null && revision != revisions.firstOrNull()?.get("revision").int) "Older revision · read-only" else null
        }
        note?.let { T(it, type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.s)) }
        key(revision, raw, diff, diffBase) {
            SelectionContainer(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(metrics.s)) {
                when {
                    diff && diffText == null -> T("Loading comparison…", type.ui, c.muted)
                    diff && diffText.isNullOrEmpty() -> T("No changes between these revisions.", type.ui, c.muted)
                    diff -> {
                        val annotated = remember(diffText, c) {
                            androidx.compose.ui.text.buildAnnotatedString {
                                diffText.orEmpty().lineSequence().forEachIndexed { i, line ->
                                    if (i > 0) append('\n')
                                    val start = length
                                    append(line)
                                    val color = when {
                                        line.startsWith("+") -> c.accent
                                        line.startsWith("-") -> c.failure
                                        else -> c.text
                                    }
                                    addStyle(androidx.compose.ui.text.SpanStyle(color = color), start, length)
                                }
                            }
                        }
                        androidx.compose.foundation.text.BasicText(annotated, style = mono)
                    }
                    markdown == null -> T("Loading plan…", type.ui, c.muted)
                    raw -> T(markdown, mono, c.text)
                    else -> Blocks(plan["blocks"], markdown, type.ui, c.text)
                }
            }
        }
        if (revision != null && markdown != null && plan["canDecide"].flag()) {
            androidx.compose.foundation.layout.FlowRow(Modifier.fillMaxWidth().padding(vertical = metrics.s),
                horizontalArrangement = Arrangement.spacedBy(metrics.s)) {
                PrimaryButton("Implement plan") { send("planning.implement", mapOf("revision" to revision)) }
                TextAction("Ask for changes") { send("planning.changes", mapOf("revision" to revision)) }
            }
        }
    }
}

/** Read-only published Markdown snapshot, independent of planning revisions. */
@Composable
internal fun ArtifactMarkdownPane(document: JsonElement?) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val markdown = document["text"].text
    var raw by remember(document["id"]) { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().padding(horizontal = metrics.m)) {
        Row(horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
            TextAction("Markdown", color = if (!raw) c.accent else c.text) { raw = false }
            TextAction("Raw", color = if (raw) c.accent else c.text) { raw = true }
        }
        key(document["id"], raw) {
            SelectionContainer(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(metrics.s)) {
                when {
                    markdown == null -> T("Loading document…", type.ui, c.muted)
                    raw -> T(markdown, type.small.copy(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace), c.text)
                    else -> Blocks(document["blocks"], markdown, type.ui, c.text)
                }
            }
        }
    }
}
